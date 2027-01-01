//! The sound of one track of a file, as that of a new one.

use std::borrow::Cow;
use std::io;
use std::mem;
use std::ops::Range;
use std::time::Duration;

use crypto_legacy::digest::md5::Md5;
use media_flac::{
    Block, BlockKind, ChannelMask, Decoder, FrameHeader, Setup as FlacSetup, StreamInfo,
};
use media_isobmff::{Code, Entry};
use media_matroska::Track as MatroskaTrack;
use media_opus::{Head, Packet as OpusPacket, RATE as OPUS_RATE};
use media_types::{Clock, Edit, Packing, Span};
use media_wav::Format;

use super::GAPS;
use super::opus::Voice;
use super::pcm::{Decoded, Raw};
use super::pieces::Pieces;
use super::timeline::Piece;
use crate::coding::Coding as StoredCoding;
use crate::exact::Exact;
use crate::input::Input;
use crate::origin::Reading;
use crate::splice::Cut;
use crate::splice::lane::{Lane, Placed};
use crate::{Caveat, Codec, ErrorKind, OggStream, Refusal, Setup, Sound, Wav};

/// Which samples of a track go where in a new file.
#[derive(Clone, Debug)]
pub(crate) struct Sequence {
    /// `None` for those that none of the chunks has.
    codings: Vec<Option<Coding>>,

    /// What the new file has, one after another. There is silence where none of them is.
    chunks: Vec<Chunk>,

    /// Where the packets are that are not in one piece.
    pieces: Pieces,

    /// What the samples are.
    pub(crate) format: Format,

    /// How many there are in all.
    pub(crate) samples: u64,
}

/// How the packets of a track are decoded, by one of its setups.
#[derive(Clone, Debug)]
pub(crate) struct Coding {
    way: Way,

    /// What the samples are then. The rate is 0 if only the clock of the track says it.
    format: Format,
}

#[derive(Clone, Debug)]
enum Way {
    Pcm(Raw),
    Flac(StreamInfo),

    /// The sound of a packet depends on those before it. So there are chunks for all that are to be decoded, even if
    /// nothing of them goes into the new file.
    Opus(Head),
}

/// Samples that are stored next to each other.
#[derive(Clone, Copy, Debug)]
struct Chunk {
    /// Which sample of the new file is the first of them.
    start: u64,

    samples: u64,

    /// Offset of the first of them, or of the packet that they are in if that has to be decoded.
    at: u64,

    /// Size of that packet, or 0.
    len: u32,

    /// How many samples of it come before them.
    skip: u32,

    /// Which coding it has.
    setup: u32,

    /// Which packet of the track that is. Two of them can share their bytes, and still each has to be decoded.
    place: usize,

    /// Whether the decoder is to forget what came before.
    is_fresh: bool,
}

/// A packet of the source.
#[derive(Clone, Copy, Debug)]
struct Held {
    at: u64,
    len: u32,
    setup: u32,
    pts: i64,
    duration: u64,

    /// Whether it only stands for others that never got here.
    is_missing: bool,

    /// What it holds, once that was looked at.
    content: Option<Content>,
}

#[derive(Clone, Copy, Debug)]
struct Content {
    samples: u64,

    /// Whether they can't be decoded.
    is_lost: bool,
}

/// What is worth telling of how a sequence was made.
#[derive(Debug, Default)]
pub(crate) struct Found {
    /// Where the source plays nothing: from which sample on, and how many.
    pub(crate) pauses: Vec<(u64, u64)>,

    /// The same where a frame is damaged.
    pub(crate) lost: Vec<(u64, u64)>,

    /// How many more of both there are.
    pub(crate) more: u64,

    /// How often a packet starts before the one before it ends, and the most samples that are left out for that.
    pub(crate) overlaps: (u64, u64),

    /// Whether a packet is damaged.
    pub(crate) is_damaged: bool,

    /// Whether packets are missing that would play.
    pub(crate) is_short: bool,

    /// Whether the samples are not those that the source has the checksum of.
    pub(crate) is_other_sound: bool,

    /// How many samples the decoder made up, as the source has none.
    pub(crate) concealed: u64,

    /// How many are too loud for the new file, counted in each channel.
    pub(crate) clipped: u64,
}

/// Works out a sequence.
struct Survey<'a, 'f> {
    lane: &'a Lane<'a>,

    /// What it plays when, on the timeline of the source.
    placed: Vec<Placed>,

    /// Why packets can't be decoded only matters if they play.
    codings: Vec<Result<Coding, Refusal>>,
    packets: Vec<Held>,
    pieces: Pieces,
    file: Input<'f>,

    /// What decodes the packets of each coding.
    decoders: Vec<Option<Decoder>>,
    block: Block,

    /// The one for Opus, and the place of the packet that it decoded last.
    voice: Option<(Voice, usize)>,

    /// Size of the packets that were read.
    read: u64,

    /// How many times packets were looked at.
    visited: usize,

    /// How many samples of all channels are to be decoded for the new file, whether they go into it or not.
    decoded: u64,

    /// The checksum of all samples until now, as long as no packet is left out.
    digest: Option<Md5>,

    /// How many packets and samples that is of.
    digested: (usize, u64),

    /// What the samples of the new file are, once there are any.
    format: Format,

    /// Where the new file starts, on the timeline of the source.
    zero: Exact,

    chunks: Vec<Chunk>,

    /// How many samples the new file has until now.
    samples: u64,

    /// How many of those come from packets.
    heard: u64,

    /// How many stand for damaged ones, without those that never got here.
    silent: u64,

    found: Found,
}

/// Which samples of the new file an edit fills.
struct Window {
    from: i64,

    /// This is the last there is if all of the track plays, and may be after the end of what is asked for.
    to: i64,

    /// From the time of a packet to when it plays on the source's timeline.
    shift: Exact,

    /// How many samples later than that says, to follow on what was before.
    offset: i64,

    /// Whether `to` is only the end of the track.
    is_open: bool,
}

/// Reads the samples of a [`Sequence`].
pub(crate) struct Player<'a> {
    sequence: &'a Sequence,
    file: Input<'static>,

    /// The chunk that is next, and how many samples of it are done.
    next: (usize, u64),

    /// How many samples of the new file are done.
    pub(crate) taken: u64,

    decoders: Vec<Option<Decoder>>,

    /// The one for Opus.
    voice: Option<Voice>,

    read: Samples,
}

/// Samples that were read last.
struct Samples {
    raw: Decoded,
    block: Block,

    /// Which of the two has them.
    is_raw: bool,

    /// Which chunk's packet they are of, if it had to be decoded.
    decoded: Option<Chunk>,
}

impl Held {
    /// Bytes at the start of an Opus packet that say how long it is.
    const OPUS_START: usize = 2;

    /// Reads all of it.
    fn read<'a>(&self, pieces: &Pieces, file: &'a mut Input<'_>) -> io::Result<Cow<'a, [u8]>> {
        pieces.read((self.at, self.len), self.len as usize, file)
    }

    /// When it is said to be over, in the track's own time.
    const fn end(&self) -> i64 {
        self.pts.saturating_add_unsigned(self.duration)
    }

    /// When the last of its samples is over, in the same time. That is before [`end`](Self::end) if nothing plays for a
    /// while after it. This is for one that may not be decoded at all.
    fn over(
        &mut self,
        codings: &[Result<Coding, Refusal>],
        clock: Clock,
        pieces: &Pieces,
        file: &mut Input<'_>,
    ) -> Result<Exact, ErrorKind> {
        let said = Exact::new(self.end(), clock).ok_or(ErrorKind::TimeRange)?;
        let Some(Ok(coding)) = codings.get(self.setup as usize) else {
            return Ok(said);
        };
        let place = (self.at, self.len);
        let samples = match (self.content, &coding.way) {
            (Some(content), _) => Some(content.samples),
            (None, Way::Pcm(raw)) => Some(u64::from(self.len) / raw.align() as u64),
            (None, Way::Flac(info)) => {
                let start = pieces.read(place, FrameHeader::MAX_SIZE, file)?;
                let header = FrameHeader::read(&start, Some(info));
                header.ok().map(|(header, _)| header.samples.into())
            }
            (None, Way::Opus(_)) => {
                let start = pieces.read(place, Self::OPUS_START, file)?;
                let samples = OpusPacket::samples_of(&start);
                samples.ok().map(u64::from)
            }
        };
        let Some(samples) = samples else {
            return Ok(said);
        };
        self.content = Some(Content {
            samples,
            is_lost: false,
        });
        let rate = Clock::per_second(coding.format.rate);
        let over = Exact::new(self.pts, clock).and_then(|pts| pts.plus(Exact::new(samples, rate)?));
        Ok(said.min(over.ok_or(ErrorKind::TimeRange)?))
    }
}

impl Chunk {
    /// Whether both are in the same packet, if they have to be decoded.
    const fn is_with(&self, other: &Self) -> bool {
        self.place == other.place
    }

    /// Reads all of its packet, if that has to be decoded.
    fn read<'a>(&self, pieces: &Pieces, file: &'a mut Input<'_>) -> io::Result<Cow<'a, [u8]>> {
        pieces.read((self.at, self.len), self.len as usize, file)
    }

    /// Which samples of its packet to take, if `left` are left to take and the packet turned out to have `len`.
    fn range(&self, left: u64, len: usize) -> Result<Range<usize>, ErrorKind> {
        let skip = self.skip as usize;
        let end = usize::try_from(left)
            .ok()
            .and_then(|left| skip.checked_add(left));
        let end = end.filter(|&end| end <= len);
        Ok(skip..end.ok_or(ErrorKind::Changed)?)
    }
}

impl Coding {
    /// The number that WAV files have for floating point.
    const WAV_FLOAT: u16 = 3;

    /// How an MP4 file says that a packet is decoded.
    pub(crate) fn of_entry(entry: &Entry, setup: &Setup) -> Result<Self, Refusal> {
        Self::check(setup)?;
        if setup.codec == Codec::Flac {
            // What a FLAC file starts with is left out there.
            let blocks = entry.get(Code(*b"dfLa")).and_then(|setup| setup.get(4..));
            return Self::of_flac(&[&FlacSetup::MARKER, blocks.unwrap_or_default()].concat());
        }
        if setup.codec == Codec::Opus {
            // The numbers are stored the other way round there.
            let head = StoredCoding::of_opus(entry).and_then(|coding| coding.setup);
            return Self::of_opus(&head.unwrap_or_default());
        }
        let raw = entry.pcm().zip(entry.audio);
        let raw = raw.and_then(|(pcm, audio)| Raw::new(pcm, audio.channels));
        let rate = setup.sound.and_then(|sound| Sound::whole(sound.rate?));
        Self::of_pcm(raw, rate, setup)
    }

    /// How a Matroska file says it.
    pub(crate) fn of_track(track: &MatroskaTrack, setup: &Setup) -> Result<Self, Refusal> {
        Self::check(setup)?;
        if setup.codec == Codec::Flac {
            return Self::of_flac(&track.setup().unwrap_or_default());
        }
        if setup.codec == Codec::Opus {
            return Self::of_opus(&track.setup().unwrap_or_default());
        }
        let raw = track.pcm().zip(track.audio.as_ref());
        let raw = raw.and_then(|(pcm, audio)| Raw::new(pcm, audio.channels));
        let rate = setup.sound.and_then(|sound| Sound::whole(sound.rate?));
        if raw.is_some() && rate.is_none() {
            return Err(Refusal::Rate);
        }
        Self::of_pcm(raw, rate, setup)
    }

    /// How an Ogg file says it.
    pub(crate) fn of_stream(stream: &OggStream) -> Result<Self, Refusal> {
        match stream.codec() {
            Codec::Opus => Self::of_opus(&stream.first),
            Codec::Other => Err(Refusal::Undecoded("a codec that is not known".into())),
            codec => Err(Refusal::Undecoded(format!("{codec} in an Ogg file"))),
        }
    }

    /// The header of a stream of Opus. `None` if it is something else.
    pub(crate) const fn head(&self) -> Option<&Head> {
        match &self.way {
            Way::Opus(head) => Some(head),
            _ => None,
        }
    }

    /// How a WAV file says it.
    pub(crate) fn of_wav(stored: &Wav, setup: &Setup) -> Result<Self, Refusal> {
        let format = &stored.format;
        let raw = format.pcm();
        let raw = raw.and_then(|pcm| Raw::new(pcm, format.channels.into()));
        if raw.is_some() && format.rate == 0 {
            return Err(Refusal::Rate);
        }
        if format.codec() == Some(Self::WAV_FLOAT) {
            let name = format!("floating-point {}", setup.coding());
            return Err(Refusal::Undecoded(name));
        }
        if Wav::has_wrong_align(format) {
            return Err(Refusal::BlockSize {
                channels: format.channels,
                bits: format.bits.unwrap_or(0),
                bytes: format.block_align,
            });
        }
        let mut coding = Self::of_pcm(raw, Some(format.rate), setup)?;
        coding.format.speakers = stored.speakers().or(coding.format.speakers);
        Ok(coding)
    }

    /// Whether its packets are here and as the codec made them.
    fn check(setup: &Setup) -> Result<(), Refusal> {
        match setup.packing {
            _ if setup.external => Err(Refusal::External),
            Packing::Whole => Ok(()),
            Packing::Encrypted => Err(Refusal::Encrypted),
            _ => Err(Refusal::Packed),
        }
    }

    fn of_pcm(raw: Option<Raw>, rate: Option<u32>, setup: &Setup) -> Result<Self, Refusal> {
        let raw = raw.ok_or_else(|| Refusal::Undecoded(setup.coding()))?;
        // From three on, it is not known here which is which.
        let channels = u8::try_from(raw.channels()).ok();
        let speakers = channels.filter(|&channels| channels <= 2);
        Ok(Self {
            way: Way::Pcm(raw),
            format: Format {
                rate: rate.unwrap_or(0),
                channels: raw.channels(),
                bits: raw.bits(),
                speakers: speakers.and_then(ChannelMask::usual).map(|mask| mask.0),
            },
        })
    }

    /// `setup` is what a FLAC file has before its first frame.
    fn of_flac(setup: &[u8]) -> Result<Self, Refusal> {
        let read = FlacSetup::read(setup);
        let read = read.map_err(|_| Refusal::Setup(Codec::Flac.to_string()))?;
        let info = read.info;
        if info.rate == 0 {
            return Err(Refusal::Rate);
        }
        let comment = read
            .blocks
            .iter()
            .find(|block| block.kind == BlockKind::Comment);
        let told = comment.and_then(|block| {
            let mask = ChannelMask::read(&setup[block.at..][..block.size]).ok()??;
            (mask.0.count_ones() <= info.channels.into()).then_some(mask)
        });
        let speakers = told.or_else(|| ChannelMask::usual(info.channels));
        Ok(Self {
            way: Way::Flac(info),
            format: Format {
                rate: info.rate,
                channels: info.channels.into(),
                bits: info.bits,
                speakers: speakers.map(|speakers| speakers.0),
            },
        })
    }

    /// `setup` is what an Opus stream in an Ogg file starts with.
    fn of_opus(setup: &[u8]) -> Result<Self, Refusal> {
        let head = Head::read(setup);
        let head = head.map_err(|_| Refusal::Setup(Codec::Opus.to_string()))?;
        Ok(Self {
            format: Voice::format(&head),
            way: Way::Opus(head),
        })
    }

    /// How much of the decoded sound the setup says to drop at the start.
    pub(crate) fn skip(&self) -> Option<Exact> {
        match &self.way {
            Way::Opus(head) => Exact::new(head.skip, Clock::per_second(OPUS_RATE)),
            _ => None,
        }
    }

    /// What decodes its packets, if each can be decoded by itself.
    const fn decoder(&self) -> Option<Decoder> {
        match self.way {
            Way::Flac(info) => Some(Decoder::new(info)),
            Way::Pcm(_) | Way::Opus(_) => None,
        }
    }

    /// Whether this is what the frames of it are.
    fn is_of(&self, header: &FrameHeader) -> bool {
        let Format {
            rate,
            channels,
            bits,
            ..
        } = self.format;
        (header.rate, u16::from(header.channels), header.bits) == (rate, channels, bits)
    }
}

impl Sequence {
    /// Goes through the sound of `lane`, whose packets have these codings, and says where each sample goes. `start` is
    /// when the source starts, and `cut` what is asked for of it. `file` is the source.
    pub(crate) fn new(
        mut lane: Lane<'_>,
        codings: Vec<Result<Coding, Refusal>>,
        start: Exact,
        cut: Option<Cut>,
        file: Input<'_>,
    ) -> Result<(Self, Found), ErrorKind> {
        if codings.iter().all(Result::is_err)
            && let Some(Err(reason)) = codings.first()
        {
            return Err(ErrorKind::refused(None, reason.clone()));
        }
        lane.end_at_damage();
        let mut survey = Survey::new(&lane, codings, cut.map_or(start, |cut| cut.from), file)?;
        let end = cut.and_then(|cut| cut.to);
        let end = end.map(|end| survey.sample(end)).transpose()?;
        survey.run(end.unwrap_or(i64::MAX))?;
        if survey.samples == 0 {
            return Err(if cut.is_some() {
                ErrorKind::NothingPlays
            } else {
                ErrorKind::NoFrames
            });
        }
        let sound: u64 = survey.chunks.iter().map(|chunk| chunk.samples).sum();
        if survey.silent > sound || sound == 0 && !survey.found.lost.is_empty() {
            return Err(ErrorKind::refused(None, Refusal::TooDamaged));
        }
        let sequence = Self {
            codings: survey.codings.into_iter().map(Result::ok).collect(),
            chunks: survey.chunks,
            pieces: survey.pieces,
            format: survey.format,
            samples: survey.samples,
        };
        Ok((sequence, survey.found))
    }

    /// These samples of sound that is not compressed and starts at `at`.
    pub(crate) fn of_samples(coding: Coding, at: u64, taken: Range<u64>) -> Self {
        let samples = taken.end - taken.start;
        let skipped = match coding.way {
            Way::Pcm(raw) => taken.start * raw.align() as u64,
            Way::Flac(_) | Way::Opus(_) => 0,
        };
        let chunk = Chunk {
            start: 0,
            samples,
            at: at + skipped,
            len: 0,
            skip: 0,
            setup: 0,
            place: 0,
            is_fresh: false,
        };
        Self {
            format: coding.format,
            codings: vec![Some(coding)],
            chunks: vec![chunk],
            pieces: Pieces::default(),
            samples,
        }
    }

    /// Starts to read it. `file` is the source, of `len` bytes.
    pub(crate) fn play(&self, len: u64, file: Reading) -> Player<'_> {
        Player {
            sequence: self,
            file: Input::new(file, len, Player::CHUNK),
            next: (0, 0),
            taken: 0,
            decoders: self
                .codings
                .iter()
                .map(|coding| coding.as_ref().and_then(Coding::decoder))
                .collect(),
            voice: None,
            read: Samples {
                raw: Decoded::default(),
                block: Block::new(),
                is_raw: false,
                decoded: None,
            },
        }
    }
}

impl<'a, 'f> Survey<'a, 'f> {
    /// Packets to keep in memory, and to go through again for edits that repeat them, at about a gigabyte.
    const MOST: usize = (1 << 30) / (size_of::<Held>() + size_of::<Chunk>());

    /// Samples that may be decoded besides those that go into the new file, which takes a few seconds.
    const SPARE: u64 = 1 << 28;

    fn new(
        lane: &'a Lane<'a>,
        mut codings: Vec<Result<Coding, Refusal>>,
        zero: Exact,
        mut file: Input<'f>,
    ) -> Result<Self, ErrorKind> {
        let mut packets: Vec<Held> = Vec::new();
        let mut pieces = Pieces::default();
        let mut missing = lane.missing().iter().peekable();
        for packet in lane.packets() {
            let refused = |reason: Refusal| Err(ErrorKind::refused(None, reason));
            if packets.len() == Self::MOST {
                return refused(Refusal::TooManyFrames);
            }
            let is_whole = packet.payload.ranges().len() == 1;
            // Samples that are not compressed are read without looking at packets.
            let is_raw = |coding: &Result<Coding, _>| {
                matches!(
                    coding,
                    Ok(Coding {
                        way: Way::Pcm(_),
                        ..
                    })
                )
            };
            let is_raw = codings.get(packet.setup as usize).is_some_and(is_raw);
            let place = pieces.add(packet.payload);
            let Some((at, len)) = place.filter(|_| is_whole || !is_raw) else {
                return refused(Refusal::Packed);
            };
            let pts = packet.pts.ok_or(ErrorKind::TimeRange)?;
            if packets.last().is_some_and(|last| last.pts > pts) {
                return refused(Refusal::OutOfOrder);
            }
            packets.push(Held {
                at,
                len,
                setup: packet.setup,
                pts,
                duration: packet.duration.unwrap_or(0),
                is_missing: missing.next_if_eq(&&packets.len()).is_some(),
                content: None,
            });
        }
        for (coding, setup) in codings.iter_mut().zip(0..) {
            let Ok(coding) = coding else {
                continue;
            };
            let mut first = packets.iter().filter(|packet| packet.setup == setup);
            if let (Way::Pcm(raw), Some(first)) = (&coding.way, first.next()) {
                // How long the packets last says it best. Some files have no room for a high rate elsewhere.
                let samples = u64::from(first.len) / raw.align() as u64;
                if coding.format.rate == 0 || first.duration == samples {
                    coding.format.rate = lane.clock().ticks_per_second();
                }
            }
        }
        let placed = lane.placed().ok_or(ErrorKind::TimeRange)?;
        let first = Self::next(
            lane,
            &placed,
            &packets,
            zero,
            &codings,
            (&pieces, &mut file),
        )?;
        let first = first.or_else(|| packets.first().copied());
        let first = first.ok_or(ErrorKind::NoFrames)?;
        let format = Self::coding(&codings, first.setup)?.format;
        let has_checksum = matches!(
            &codings[..],
            [Ok(Coding { way: Way::Flac(info), .. })] if info.md5.is_some()
        );
        Ok(Self {
            lane,
            placed,
            decoders: codings
                .iter()
                .map(|coding| coding.as_ref().ok().and_then(Coding::decoder))
                .collect(),
            codings,
            packets,
            pieces,
            file,
            block: Block::new(),
            voice: None,
            read: 0,
            visited: 0,
            decoded: 0,
            digest: has_checksum.then(Md5::new),
            digested: (0, 0),
            format,
            zero,
            chunks: Vec::new(),
            samples: 0,
            heard: 0,
            silent: 0,
            found: Found::default(),
        })
    }

    /// How the packets with this setup are decoded.
    fn coding(codings: &[Result<Coding, Refusal>], setup: u32) -> Result<&Coding, ErrorKind> {
        let coding = codings.get(setup as usize).ok_or(ErrorKind::Changed)?;
        let refused = |reason: &Refusal| ErrorKind::refused(None, reason.clone());
        coding.as_ref().map_err(refused)
    }

    /// The first packet that plays from this time on.
    fn next(
        lane: &Lane<'_>,
        placed: &[Placed],
        packets: &[Held],
        time: Exact,
        codings: &[Result<Coding, Refusal>],
        (pieces, file): (&Pieces, &mut Input<'_>),
    ) -> Result<Option<Held>, ErrorKind> {
        let clock = lane.clock();
        for on in placed.iter().filter(|on| on.to > time && on.from < on.to) {
            let Some(start) = on.edit.start() else {
                continue;
            };
            let times = Exact::new(start, clock).and_then(|start| {
                let shift = start.minus(on.from)?;
                let from = on.from.max(time).plus(shift)?;
                Some((from, on.to.plus(shift)?, from.whole_ticks_of(clock)?))
            });
            let (from, to, tick) = times.ok_or(ErrorKind::TimeRange)?;
            let started = packets.partition_point(|packet| packet.pts <= tick);
            // The last that has started may be over. Then there is nothing until the next.
            let place = started.saturating_sub(1);
            for held in packets.iter().skip(place).take(2) {
                let starts = Exact::new(held.pts, clock).ok_or(ErrorKind::TimeRange)?;
                let mut looked_at = *held;
                if starts < to && looked_at.over(codings, clock, pieces, file)? > from {
                    return Ok(Some(*held));
                }
            }
        }
        Ok(None)
    }

    /// The clock that counts the samples of the new file.
    const fn clock(&self) -> Clock {
        Clock::per_second(self.format.rate)
    }

    /// Which sample of the new file plays at this time of the source. Those before the first are below zero.
    fn sample(&self, time: Exact) -> Result<i64, ErrorKind> {
        let since = time.minus(self.zero);
        let sample = since.and_then(|since| since.ticks_of(self.clock()));
        sample.ok_or(ErrorKind::TimeRange)
    }

    /// Goes through everything that plays before the sample `end`.
    fn run(&mut self, end: i64) -> Result<(), ErrorKind> {
        let mut before: Option<Window> = None;
        let placed = mem::take(&mut self.placed);
        for (place, on) in placed.iter().enumerate() {
            let Some(mut window) = self.window(on, end)? else {
                before = None;
                continue;
            };
            // Whatever comes next starts when it is said to, even if a packet has more samples than it says.
            if window.is_open && place + 1 < placed.len() {
                let last = self.sample(on.to)?;
                window.to = last.saturating_add_unsigned(self.rounding());
            }
            // The one before may have ended a little earlier or later than it says. Then all that follow it do.
            let late = self.taken().saturating_sub(window.from);
            window.offset = match before {
                None => late.max(0),
                Some(before)
                    if before.is_open && late.abs_diff(before.offset) <= self.rounding() =>
                {
                    late
                }
                Some(before) => before.offset,
            };
            window.from = window
                .from
                .checked_add(window.offset)
                .ok_or(ErrorKind::TimeRange)?;
            // What is asked for ends when it is said to.
            window.to = window.to.saturating_add(window.offset).min(end);
            self.fill(&window)?;
            before = Some(window);
        }
        self.check_sum();
        self.wait(&placed, end)
    }

    /// Adds silence until `end` if what is asked for ends in a pause, and not after the last that plays.
    fn wait(&mut self, placed: &[Placed], end: i64) -> Result<(), ErrorKind> {
        let left = end.saturating_sub(self.taken()).unsigned_abs();
        let is_whole = end == i64::MAX;
        if is_whole || self.samples == 0 || self.taken() >= end || left <= self.rounding() {
            return Ok(());
        }
        let time = Exact::new(end, self.clock()).and_then(|end| end.plus(self.zero));
        let time = time.ok_or(ErrorKind::TimeRange)?;
        let (codings, file) = (&self.codings, (&self.pieces, &mut self.file));
        if Self::next(self.lane, placed, &self.packets, time, codings, file)?.is_some() {
            self.pause(left);
        }
        Ok(())
    }

    /// Which samples an edit fills, if any of them are before `end`. `None` if there are none, or it shows nothing.
    fn window(&mut self, on: &Placed, end: i64) -> Result<Option<Window>, ErrorKind> {
        let (from, to) = (self.sample(on.from)?, self.sample(on.to)?);
        if to.min(end) <= 0 || from >= to.min(end) {
            return Ok(None);
        }
        let start = match on.edit {
            Edit::Empty(_) => return Ok(None),
            Edit::Play { start, .. } => start,
            _ => return Err(ErrorKind::refused(None, Refusal::Speed)),
        };
        let clock = self.lane.clock();
        let range = || ErrorKind::TimeRange;
        let shift = Exact::new(start, clock).and_then(|start| on.from.minus(start));
        let shift = shift.ok_or_else(range)?;
        // Lengths are often rounded to milliseconds. That is no reason to drop the last few samples.
        let last = Exact::new(self.lane.end, clock).and_then(|end| end.plus(shift));
        let last = self.sample(last.ok_or_else(range)?)?;
        let is_open = to.saturating_add_unsigned(self.rounding()) >= last;
        let until = if to > end {
            self.track_time(end, shift)
        } else {
            let until = on.to.minus(shift).and_then(|to| to.ticks_of(clock));
            until.ok_or(ErrorKind::TimeRange)
        };
        self.found.is_short |= self.lane.is_short(until?);
        Ok(Some(Window {
            from: from.max(0),
            to: if is_open { i64::MAX } else { to },
            shift,
            offset: 0,
            is_open,
        }))
    }

    /// When a sample of the new file is on in the track's own time, rounded down.
    fn track_time(&self, sample: i64, shift: Exact) -> Result<i64, ErrorKind> {
        let time = self.exact_time(sample, shift)?;
        let ticks = time.whole_ticks_of(self.lane.clock());
        ticks.ok_or(ErrorKind::TimeRange)
    }

    /// When a sample of the new file is on in the track's own time.
    fn exact_time(&self, sample: i64, shift: Exact) -> Result<Exact, ErrorKind> {
        let time = Exact::new(sample, self.clock());
        let time = time.and_then(|time| time.plus(self.zero)?.minus(shift));
        time.ok_or(ErrorKind::TimeRange)
    }

    /// By how many samples the end of an edit can be off from that of what it plays.
    fn rounding(&self) -> u64 {
        let edits = self.lane.timing.edits.iter();
        let mut lengths = edits.filter_map(|edit| match edit {
            Edit::Play { length, .. } => *length,
            _ => None,
        });
        let clock = self.lane.clock();
        let of_length = lengths.next().map_or(clock, |length| length.clock);
        self.slack(clock) + self.slack(of_length)
    }

    /// By how many samples a time can be off that is rounded to a tick of `clock`.
    fn slack(&self, clock: Clock) -> u64 {
        let (rate, ticks) = (self.format.rate, clock.ticks_per_second());
        if ticks.is_multiple_of(rate) {
            0
        } else {
            // Two such times are off by less than a tick from one another.
            u64::from(rate.div_ceil(ticks))
        }
    }

    /// The same as `samples`, to compare with places.
    fn taken(&self) -> i64 {
        i64::try_from(self.samples).unwrap_or(i64::MAX)
    }

    /// Puts the packets into `window` that are on then.
    fn fill(&mut self, window: &Window) -> Result<(), ErrorKind> {
        if window.from >= window.to {
            return Ok(());
        }
        let clock = self.lane.clock();
        let slack = self.slack(clock);
        let from = window.from.saturating_sub(window.offset);
        let on = self.track_time(from, window.shift)?;
        let from = self.exact_time(from, window.shift)?;
        // The last that has started may still be on. With a coarse clock that can be several.
        let started = self.packets.partition_point(|packet| packet.pts <= on);
        let last = started.saturating_sub(1);
        let last = self.packets.get(last).map_or(on, |last| last.pts);
        let first = self.packets.partition_point(|packet| packet.pts < last);
        let mut before = None;
        for place in first..self.packets.len() {
            self.visit()?;
            let Held { pts, setup, .. } = self.packets[place];
            if self.is_other(setup) {
                // What was before need not fit.
                let held = &mut self.packets[place];
                if held.over(&self.codings, clock, &self.pieces, &mut self.file)? <= from {
                    continue;
                }
            }
            let time = Exact::new(pts, clock).and_then(|time| time.plus(window.shift));
            let time = self.sample(time.ok_or(ErrorKind::TimeRange)?)?;
            let said = time.saturating_add(window.offset);
            let end = before.unwrap_or(said);
            // Times are rounded, and samples follow one another without a gap.
            let start = if said.abs_diff(end) <= slack {
                end
            } else {
                said
            };
            if start >= window.to {
                break;
            }
            let content = self.content(place, start.max(window.from))?;
            let all = start..start.saturating_add_unsigned(content.samples);
            before = Some(all.end.max(end));
            // What was before never plays again, whichever packet it was in.
            let fits = all.start.max(window.from).max(self.taken())..all.end.min(window.to);
            if all.start < end {
                let (count, most) = &mut self.found.overlaps;
                *count += 1;
                *most = (*most).max(end.min(all.end).abs_diff(all.start));
            }
            if fits.start < fits.end {
                let skip = fits.start.abs_diff(all.start);
                let at = |sample: i64| sample.unsigned_abs();
                self.add(
                    at(fits.start)..at(fits.end),
                    place,
                    skip,
                    setup,
                    content.is_lost,
                )?;
            }
        }
        Ok(())
    }

    /// Counts that a packet is looked at, as edits can have the same ones play again and again.
    fn visit(&mut self) -> Result<(), ErrorKind> {
        self.visited += 1;
        if self.visited > Self::MOST {
            return Err(ErrorKind::refused(None, Refusal::TooManyFrames));
        }
        Ok(())
    }

    /// Whether packets with this setup can't go into the new file.
    fn is_other(&self, setup: u32) -> bool {
        let coding = Self::coding(&self.codings, setup);
        coding.map_or(true, |coding| coding.format != self.format)
    }

    /// What a packet holds that starts with this sample of the new file.
    fn content(&mut self, place: usize, start: i64) -> Result<Content, ErrorKind> {
        let held = self.packets[place];
        let coding = Self::coding(&self.codings, held.setup)?;
        if coding.format != self.format {
            return Err(self.changes(start));
        }
        if let Some(content) = held.content {
            return Ok(content);
        }
        let content = match &coding.way {
            Way::Pcm(raw) => {
                let align = raw.align() as u64;
                let len = u64::from(held.len);
                self.found.is_damaged |= !len.is_multiple_of(align);
                Content {
                    samples: len / align,
                    is_lost: false,
                }
            }
            Way::Flac(_) => self.decode(place, start)?,
            Way::Opus(_) => self.check(place)?,
        };
        self.packets[place].content = Some(content);
        Ok(content)
    }

    /// Counts that all of a packet is read, which is done once to know what it holds.
    fn count(&mut self, held: Held) -> Result<(), ErrorKind> {
        self.read += u64::from(held.len);
        if self.read > self.file.len {
            // They would have to be the same bytes over and over.
            return Err(ErrorKind::refused(None, Refusal::TooDamaged));
        }
        Ok(())
    }

    /// The same for one of Opus. Only its frames have to be found for that.
    fn check(&mut self, place: usize) -> Result<Content, ErrorKind> {
        let held = self.packets[place];
        self.count(held)?;
        let Way::Opus(opus) = &Self::coding(&self.codings, held.setup)?.way else {
            return Err(ErrorKind::Changed);
        };
        // So much of one that is too large still says how long it is.
        let most = usize::try_from(Voice::most_bytes(opus)).unwrap_or(usize::MAX);
        let packet = self
            .pieces
            .read((held.at, held.len), most, &mut self.file)?;
        let samples = opus.samples_of(&packet).ok();
        let Some(samples) = samples.filter(|_| packet.len() == held.len as usize) else {
            let samples = OpusPacket::samples_of(&packet).ok();
            self.found.is_damaged = true;
            return Ok(Content {
                samples: self.lost(place, samples.map(u64::from)),
                is_lost: true,
            });
        };
        let samples = u64::from(samples);
        // How long the last one lasts says where the sound ended before it was encoded.
        let is_last = place + 1 == self.packets.len();
        let is_exact = self.slack(self.lane.clock()) == 0;
        let ticks = i64::try_from(held.duration).unwrap_or(i64::MAX);
        let said = self.lane.clock().convert(ticks, self.clock());
        let said = said.map(i64::unsigned_abs);
        let said = said.filter(|&said| said > 0 && is_last && is_exact);
        Ok(Content {
            samples: said.map_or(samples, |said| said.min(samples)),
            is_lost: false,
        })
    }

    /// The same for one that has to be decoded to know.
    fn decode(&mut self, place: usize, start: i64) -> Result<Content, ErrorKind> {
        let held = self.packets[place];
        self.count(held)?;
        let packet = held.read(&self.pieces, &mut self.file)?;
        let decoder = &mut self.decoders[held.setup as usize];
        let decoder = decoder.as_mut().ok_or(ErrorKind::Changed)?;
        let header = match decoder.decode_packet(&packet, &mut self.block) {
            Ok(()) => self.block.header().copied(),
            Err(error) => {
                self.found.is_damaged = true;
                let samples = error.frame.map(|header| header.samples.into());
                return Ok(Content {
                    samples: self.lost(place, samples),
                    is_lost: true,
                });
            }
        };
        let coding = Self::coding(&self.codings, held.setup)?;
        if header.is_some_and(|header| !coding.is_of(&header)) {
            return Err(self.changes(start));
        }
        self.digest(place)?;
        Ok(Content {
            samples: self.block.len() as u64,
            is_lost: false,
        })
    }

    /// How many samples a packet has that can't be decoded, if its header can be read and says `header`.
    fn lost(&self, place: usize, header: Option<u64>) -> u64 {
        let held = self.packets[place];
        let clock = self.lane.clock();
        let lasts = clock.convert(held.end().saturating_sub(held.pts), self.clock());
        let lasts = lasts.map_or(0, i64::unsigned_abs);
        // All frames of most files have the same length, but for the last.
        let usual = match Self::coding(&self.codings, held.setup) {
            Ok(Coding {
                way: Way::Flac(info),
                ..
            }) => (info.min_block == info.max_block).then_some(info.max_block.into()),
            _ => None,
        };
        // Those are exact, and times may be rounded.
        let slack = self.slack(clock);
        let mut exact = header.into_iter().chain(usual);
        let exact = exact.find(|samples| samples.abs_diff(lasts) <= slack);
        exact
            .or(Some(lasts).filter(|&lasts| lasts > 0))
            .or(header)
            .unwrap_or(0)
    }

    /// Why there can't be other sound from this sample of the new file on.
    fn changes(&self, start: i64) -> ErrorKind {
        let at = Exact::new(start, self.clock()).map_or(Duration::MAX, Exact::duration);
        ErrorKind::refused(None, Refusal::Changes { at })
    }

    /// Adds the frame that was decoded last to the checksum, if it is the next.
    fn digest(&mut self, place: usize) -> Result<(), ErrorKind> {
        let (packets, samples) = self.digested;
        if place != packets {
            self.digest = None;
        }
        if let Some(digest) = &mut self.digest {
            let mut bytes = Vec::new();
            self.block.put_md5_input(&mut bytes);
            digest.update(&bytes).map_err(io::Error::other)?;
            self.digested = (packets + 1, samples + self.block.len() as u64);
        }
        Ok(())
    }

    /// Compares the checksum of the source with that of its samples, if all of them were decoded.
    fn check_sum(&mut self) {
        let (_, samples) = self.digested;
        let Some(Ok(Coding {
            way: Way::Flac(info),
            ..
        })) = self.codings.first()
        else {
            return;
        };
        // Part of a stream can have the setup of all of it.
        if info.samples != Some(samples) {
            return;
        }
        if let Some(digest) = self.digest.take() {
            let sum = digest.finalize().into_bytes();
            self.found.is_other_sound = info.md5 != Some(sum);
        }
    }

    /// Adds this many samples of silence, as nothing plays then.
    fn pause(&mut self, samples: u64) {
        let Found { pauses, more, .. } = &mut self.found;
        Found::note(pauses, more, (self.samples, samples));
        self.samples += samples;
    }

    /// Adds samples of a packet, from the one after `skip` on, or silence if they are lost.
    fn add(
        &mut self,
        new: Range<u64>,
        place: usize,
        skip: u64,
        setup: u32,
        is_lost: bool,
    ) -> Result<(), ErrorKind> {
        let samples = new.end - new.start;
        let paused = new.start - self.samples;
        if paused > 0 {
            self.pause(paused);
        }
        self.samples = new.end;
        self.heard += if is_lost { 0 } else { samples };
        let is_damaged = !is_lost && self.hear(place, new.start, skip..skip + samples)?;
        if is_lost || is_damaged {
            // What never got here makes what is there no worse.
            let is_missing = self.packets[place].is_missing;
            self.silent += if is_missing { 0 } else { samples };
            Found::note(
                &mut self.found.lost,
                &mut self.found.more,
                (new.start, samples),
            );
            return Ok(());
        }
        let held = self.packets[place];
        let mut chunk = Chunk {
            start: new.start,
            samples,
            at: held.at,
            len: held.len,
            // Packets have fewer than 2^32 samples.
            skip: u32::try_from(skip).unwrap_or(u32::MAX),
            setup,
            place,
            is_fresh: false,
        };
        match Self::coding(&self.codings, setup)?.way {
            Way::Pcm(raw) => {
                let align = raw.align() as u64;
                chunk.at += skip * align;
                (chunk.len, chunk.skip) = (0, 0);
                if let Some(last) = self.chunks.last_mut()
                    && last.setup == setup
                    && last.start + last.samples == chunk.start
                    && last.at + last.samples * align == chunk.at
                {
                    last.samples += samples;
                    return Ok(());
                }
            }
            Way::Flac(_) if !self.chunks.last().is_some_and(|last| last.is_with(&chunk)) => {
                let decoded = held.content.map_or(0, |content| content.samples);
                self.charge(decoded, self.format.channels.into())?;
            }
            Way::Flac(_) => {}
            Way::Opus(_) => {
                // There is one for the packet, which has none of its samples yet.
                let last = self
                    .chunks
                    .pop_if(|last| last.samples == 0 && last.is_with(&chunk));
                chunk.is_fresh = last.is_some_and(|last| last.is_fresh);
            }
        }
        self.chunks.push(chunk);
        Ok(())
    }

    /// Counts that so many samples of so many channels are to be decoded for the new file. Edits may play a sample each
    /// of long packets, which have to be decoded for that every time. Silence between them costs nothing, so it does not
    /// allow for more.
    fn charge(&mut self, samples: u64, channels: u64) -> Result<(), ErrorKind> {
        self.decoded = self.decoded.saturating_add(samples * channels);
        let written = self.heard.saturating_mul(self.format.channels.into());
        if self.decoded > Self::SPARE.saturating_add(written.saturating_mul(16)) {
            return Err(ErrorKind::refused(None, Refusal::TooManyFrames));
        }
        Ok(())
    }

    /// If the packet at `place` is one of Opus, has the decoder go on to it, and adds a chunk without samples for every
    /// packet that is decoded for that. The samples `taken` of it are to be heard from `start` on in the new file. Says
    /// whether they can't be, as the packet is damaged.
    fn hear(&mut self, place: usize, start: u64, taken: Range<u64>) -> Result<bool, ErrorKind> {
        let setup = self.packets[place].setup;
        if !matches!(Self::coding(&self.codings, setup)?.way, Way::Opus(_)) {
            self.voice = None;
            return Ok(false);
        }
        let (first, mut is_fresh) = self.settled(place)?;
        let Way::Opus(opus) = &Self::coding(&self.codings, setup)?.way else {
            return Err(ErrorKind::Changed);
        };
        let width = Voice::width(opus);
        if is_fresh {
            self.voice = Some((Voice::new(opus), first));
            // That takes time too.
            self.charge(Voice::PREROLL, width)?;
        }
        for place in first..=place {
            let held = self.packets[place];
            let Some(content) = held.content.filter(|content| !content.is_lost) else {
                continue;
            };
            self.charge(content.samples, width)?;
            let (voice, last) = self.voice.as_mut().ok_or(ErrorKind::Changed)?;
            let decoded = voice.decode(&held.read(&self.pieces, &mut self.file)?);
            decoded.map_err(|_| ErrorKind::Changed)?;
            *last = place;
            self.found.is_damaged |= voice.block.damaged() > 0;
            self.chunks.push(Chunk {
                start,
                samples: 0,
                at: held.at,
                len: held.len,
                skip: 0,
                setup,
                place,
                is_fresh: mem::take(&mut is_fresh),
            });
        }

        let (voice, _) = self.voice.as_ref().ok_or(ErrorKind::Changed)?;
        if voice.block.damaged() > 0 {
            return Ok(true);
        }
        // No packet has more than 5760.
        let samples = taken.end - taken.start;
        self.found.concealed += samples.min(voice.block.concealed() as u64);
        let range = usize::try_from(taken.start).ok();
        let range = range.zip(usize::try_from(taken.end).ok());
        let (start, end) = range.ok_or(ErrorKind::TimeRange)?;
        self.found.clipped += voice.clipped(start..end);
        Ok(false)
    }

    /// Which packet of Opus to decode next to get to the one at `place`, or the one after it if that was decoded last.
    /// Also whether that is to be done as if nothing came before.
    fn settled(&mut self, place: usize) -> Result<(usize, bool), ErrorKind> {
        let last = self.voice.as_ref().map(|&(_, last)| last);
        if last == Some(place) {
            return Ok((place + 1, false));
        }
        let setup = self.packets[place].setup;
        let mut first = place;
        let mut samples = 0;
        while first > 0 && samples < Voice::PREROLL && self.packets[first - 1].setup == setup {
            if last == Some(first - 1) {
                return Ok((first, false));
            }
            self.visit()?;
            first -= 1;
            // This one has the right format, as all with this setup have the same.
            let content = self.content(first, 0)?;
            if !content.is_lost {
                samples += content.samples;
            }
        }
        Ok((first, true))
    }
}

impl Found {
    /// Says so of the `track`, whose sound has this `rate`.
    pub(crate) fn tell(&self, track: u32, rate: u32, caveats: &mut Vec<Caveat>) {
        let time = |samples| Span::new(samples, Clock::per_second(rate)).to_duration();
        caveats.extend(self.is_short.then_some(Caveat::CutShort { track }));
        caveats.extend(self.is_other_sound.then_some(Caveat::OtherSound));
        caveats.extend(self.lost.iter().map(|&(at, length)| Caveat::Silence {
            at: time(at),
            length: time(length),
        }));
        caveats.extend(self.pauses.iter().map(|&(at, length)| Caveat::Pause {
            at: time(at),
            length: time(length),
        }));
        let (count, longest) = self.overlaps;
        caveats.extend((count > 0).then_some(Caveat::Overlaps {
            track,
            count,
            longest: time(longest),
        }));
        caveats.extend((self.concealed > 0).then(|| Caveat::Concealed {
            track,
            length: time(self.concealed),
        }));
        caveats.extend((self.clipped > 0).then_some(Caveat::Clipped {
            track,
            count: self.clipped,
        }));
    }

    /// Adds a gap to a list, or to the count of those that are not listed. One that follows on the last becomes a
    /// part of that.
    fn note(list: &mut Vec<(u64, u64)>, more: &mut u64, (at, samples): (u64, u64)) {
        if let Some((start, length)) = list.last_mut()
            && *start + *length == at
        {
            *length += samples;
        } else if list.len() < GAPS {
            list.push((at, samples));
        } else {
            *more += 1;
        }
    }
}

impl Player<'_> {
    /// Bytes to read at once. Next to pictures there is seldom more sound in one place.
    pub(crate) const CHUNK: u64 = 1 << 16;

    /// Bytes of uncompressed sound to decode at once.
    const PART: usize = 1 << 16;

    /// What it reads from.
    pub(crate) const fn reading(&self) -> &Reading {
        self.file.reading()
    }

    /// Reads some more, and says what of it goes into the new file. `None` if nothing more does.
    pub(crate) fn next(&mut self) -> Result<Option<Piece>, ErrorKind> {
        let (place, done) = self.next;
        let Some(chunk) = self.sequence.chunks.get(place) else {
            let silence = self.sequence.samples - self.taken;
            self.taken = self.sequence.samples;
            return Ok((silence > 0).then_some(Piece {
                silence,
                taken: 0..0,
            }));
        };
        let silence = chunk.start + done - self.taken;
        let left = chunk.samples - done;
        let coding = self.sequence.codings[chunk.setup as usize].as_ref();
        let taken = match &coding.ok_or(ErrorKind::Changed)?.way {
            Way::Pcm(raw) => {
                let most = (Self::PART / raw.align()).max(1);
                let samples = usize::try_from(left).map_or(most, |left| left.min(most));
                let start = chunk.at + done * raw.align() as u64;
                let end = start + (samples * raw.align()) as u64;
                raw.read(self.file.get(start..end)?, &mut self.read.raw);
                self.read.is_raw = true;
                self.read.decoded = None;
                0..samples
            }
            Way::Opus(head) => {
                if !self.read.decoded.is_some_and(|last| last.is_with(chunk)) {
                    if chunk.is_fresh {
                        self.voice = Some(Voice::new(head));
                    }
                    let voice = self.voice.as_mut().ok_or(ErrorKind::Changed)?;
                    let packet = chunk.read(&self.sequence.pieces, &mut self.file)?;
                    voice.decode(&packet).map_err(|_| ErrorKind::Changed)?;
                    voice.put(&mut self.read.raw);
                }
                self.read.decoded = Some(*chunk);
                self.read.is_raw = true;
                chunk.range(left, self.read.raw.len())?
            }
            Way::Flac(_) => {
                let is_here = |last: Chunk| last.is_with(chunk);
                if !self.read.decoded.take().is_some_and(is_here) {
                    let packet = chunk.read(&self.sequence.pieces, &mut self.file)?;
                    let decoder = &mut self.decoders[chunk.setup as usize];
                    let decoder = decoder.as_mut().ok_or(ErrorKind::Changed)?;
                    let result = decoder.decode_packet(&packet, &mut self.read.block);
                    result.map_err(|_| ErrorKind::Changed)?;
                }
                self.read.decoded = Some(*chunk);
                self.read.is_raw = false;
                chunk.range(left, self.read.block.len())?
            }
        };
        let samples = (taken.end - taken.start) as u64;
        self.next = if samples == left {
            (place + 1, 0)
        } else {
            (place, done + samples)
        };
        self.taken += silence + samples;
        Ok(Some(Piece { silence, taken }))
    }

    /// These samples of each channel in turn, of what was read last.
    pub(crate) fn channels(&self, taken: Range<usize>) -> impl Iterator<Item = &[i32]> {
        let Samples {
            raw, block, is_raw, ..
        } = &self.read;
        let raw = is_raw.then(|| raw.channels(taken.clone()));
        let decoded =
            (!is_raw).then(|| block.channels().map(move |samples| &samples[taken.clone()]));
        raw.into_iter()
            .flatten()
            .chain(decoded.into_iter().flatten())
    }
}
