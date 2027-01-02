//! Reading the first pages of an Ogg file, and the last.

mod coding;
pub(crate) mod lengths;
mod stream;
mod tags;

pub use stream::OpusStream;

use std::io;

use media_vorbis::Modes;

use media_ogg::{End, ErrorKind as Unreadable, Event, Page, Reader, Reason, Skipped, Step, Stream};
use media_opus::Packet;
use media_types::{Clock, Packing, Payload, Span};

use crate::input::Input;
use crate::note::Notes;
use crate::ogg::coding::Coding;
use crate::ogg::lengths::Lengths;
use crate::{Codec, Coverage, ErrorKind, Fault, Length, Moment, Mp4, Note, Setup, Track};

/// An Ogg file as it is stored, but for most of its pages.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Ogg {
    /// Its streams in the order of the file. Each is a track, except for Skeleton, which describes the others.
    pub streams: Vec<OggStream>,

    /// Whether more files follow in this one. Internet radio puts one behind the other for each song.
    ///
    /// Only the first is described then, and how long that lasts is not known. If a later one has the same
    /// [numbers](Stream::serial) as the first and starts more than 128 KiB before the end, it isn't noticed, and the
    /// length is wrong.
    pub has_more_files: bool,
}

/// A stream of an [`Ogg`] file.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct OggStream {
    /// Which it is, and where it starts.
    pub stream: Stream,

    /// Its first packet, which tells the codec, but no more than its first 1024 bytes. Empty if it is damaged.
    pub first: Vec<u8>,

    /// The granule position at which its first sound starts, going by the first page that has some. That is below zero
    /// if there is more on that page than the position of its end allows.
    ///
    /// Only for Opus, Vorbis and FLAC. A positive offset can occur in streams cut from longer ones.
    pub start: Option<i64>,

    /// Its last page that has a granule position. `None` if there is none near the end of the file, or
    /// [more files](Ogg::has_more_files) follow.
    pub end: Option<End>,

    coding: Coding,
}

/// What is wrong in an Ogg file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OggFault {
    /// Nothing can be read from there on.
    #[error("{0}")]
    Unreadable(Unreadable),

    /// These bytes were passed over.
    #[error("{size} bytes can't be used: {reason}")]
    Skipped {
        /// How many.
        size: u64,

        /// Why.
        reason: Reason,
    },

    /// The first packet of a stream, which says what a decoder has to know.
    #[error("the header of the stream that starts here is damaged")]
    Header,

    /// The second packet of an Opus stream is not the one with its tags, which every such stream has to have, and nothing
    /// was passed over that it can have been in. This crate takes it for sound.
    #[error("the Opus stream has no tags here, where they have to be")]
    NoTags,

    /// A packet of Opus can't be decoded.
    #[error("this packet can't be decoded: {0}")]
    Packet(media_opus::Error),

    /// The setup packet could not be read for Vorbis timing.
    #[error("the Vorbis setup packet could not be read")]
    VorbisSetup,

    /// A Vorbis audio packet has an invalid mode or an incomplete window description.
    #[error("the Vorbis audio packet has an invalid block header")]
    VorbisBlock,

    /// A page can't end when it says: before zero, before all that ends on it can have played, or before the start of the
    /// stream. So it is with the last page of Opus too if nothing is left to be heard.
    #[error("the position of this page can't be right")]
    Position,
}

/// A stream whose first pages are being read.
struct Opening {
    stream: OggStream,

    /// How many of its packets were read.
    packets: u64,

    /// How many of them are sound.
    sounds: u64,

    /// How long those of Opus last.
    lengths: Lengths,

    /// Setup modes and the overlap counted before the first granule position.
    vorbis: Option<(Modes, u32, u64)>,

    /// Whether bytes were passed over after it had started, which can have been its own.
    has_skipped: bool,

    /// Whether all is known that was looked for.
    is_done: bool,
}

impl Ogg {
    /// Headers may be so long, with pictures in them. That is 120 MiB, past which RFC 7845 (section 5.2) allows to
    /// give up, and a bit.
    const MOST_HEADERS: u64 = 1 << 27;

    /// The part at the end of a file to look for last pages in.
    const TAIL: u64 = 2 * Reader::MOST;

    /// Whether these first bytes of a file can be those of one.
    pub(crate) fn may_start_with(start: &[u8]) -> bool {
        start.len() >= 4 && Reader::may_start_with(start)
    }

    /// Reads up to the first sound of each stream, and then the end of the file.
    pub(crate) fn read(
        input: &mut Input<'_>,
        notes: &mut Notes,
    ) -> Result<(Self, Coverage), ErrorKind> {
        let mut reader = Reader::new(input.len);
        let mut streams: Vec<Opening> = Vec::new();
        let mut has_more_files = false;
        let mut tail = input.len.saturating_sub(Self::TAIL);
        let mut at = 0;
        // Only a page that is not the first of its stream shows that no more of them start.
        let mut has_begun = false;
        let coverage = loop {
            if at > Self::MOST_HEADERS || has_begun && streams.iter().all(|opening| opening.is_done)
            {
                break Coverage::UpTo { at };
            }
            let event = match reader.read(input.at, &input.bytes) {
                Ok(Step::Event(event)) => event,
                Ok(Step::Need(range)) => {
                    // Damage can go on for as long as headers can.
                    at = at.max(range.start);
                    input.get(range)?;
                    continue;
                }
                Ok(Step::Done) => break Coverage::Whole,
                Err(error) => {
                    let kind = OggFault::Unreadable(error.kind);
                    let at = error.at;
                    break Coverage::Stopped(Fault::Ogg { at, kind });
                }
            };
            match event {
                Event::Stream(stream) => streams.push(Opening::new(stream)),
                Event::Page(page) => {
                    // If the tail starts inside a page we already know,
                    // skip its payload as a unit. It may contain an entire
                    // second Ogg page, for example in an Opus comment.
                    if page.range.contains(&tail) {
                        tail = page.range.start;
                    }
                    at = page.range.end;
                    if let Some(opening) = streams.get_mut(page.stream as usize) {
                        has_begun |= opening.packets > 0;
                        opening.add(&page, input, notes)?;
                    }
                }
                Event::NextFile { .. } => {
                    has_more_files = true;
                    break Coverage::UpTo { at };
                }
                Event::Skipped(skipped) => {
                    notes.damaged(OggFault::skipped(&skipped));
                    for opening in &mut streams {
                        opening.has_skipped = true;
                    }
                }
                _ => {}
            }
        };
        if let Coverage::Stopped(fault) = &coverage
            && streams.is_empty()
        {
            return Err(fault.clone().into());
        }
        let mut streams: Vec<_> = streams.into_iter().map(|opening| opening.stream).collect();
        if !has_more_files && !matches!(coverage, Coverage::Stopped(_)) {
            let ends = reader.ends(tail, input.get(tail..input.len)?);
            has_more_files = ends.is_none();
            for (stream, end) in streams.iter_mut().zip(ends.unwrap_or_default()) {
                stream.end = end;
                stream.check_end(notes);
            }
            let tracks = streams.iter().filter(|stream| stream.is_track());
            for (stream, track) in tracks.zip(0..) {
                if stream.end.is_some_and(|end| !end.is_last) {
                    notes.push(Note::NoEnd { track });
                }
            }
        }
        if has_more_files {
            notes.push(Note::MoreFiles);
        }
        if streams.iter().all(|stream| !stream.is_track()) {
            return Err(ErrorKind::NoTracks(notes.first_damage().cloned()));
        }
        let stored = Self {
            streams,
            has_more_files,
        };
        Ok((stored, coverage))
    }

    /// The streams that are tracks.
    pub(crate) fn tracks(&self) -> impl Iterator<Item = &OggStream> {
        self.streams.iter().filter(|stream| stream.is_track())
    }

    /// One track for each stream but Skeleton.
    pub(crate) fn describe(&self) -> Vec<Track> {
        // Tracks of one file start at different positions if it is a part of a longer one. If nobody can say when some of
        // them start, the others don't get moved.
        let starts = self.tracks().map(OggStream::moment);
        let first = starts
            .collect::<Option<Vec<_>>>()
            .and_then(|starts| starts.into_iter().min_by_key(|start| start.nanoseconds()));
        let tracks = (0..).zip(self.tracks());
        tracks
            .map(|(index, stream)| stream.track(index, first))
            .collect()
    }

    /// How long it plays, given its tracks.
    pub(crate) fn length(tracks: &[Track]) -> Option<Length> {
        Mp4::length(tracks)
    }
}

impl OggStream {
    /// Maximum packet size per Opus stream, including padding.
    //~ models rfc7845#6
    pub(crate) const OPUS_PACKET_BYTES: u32 = 61_440;

    /// Bytes of a name to show for a codec that is not known here.
    const NAME: usize = 8;

    /// Which codec it has.
    #[must_use]
    pub const fn codec(&self) -> Codec {
        self.coding.codec()
    }

    /// Identification fields for a Vorbis stream.
    pub(crate) fn vorbis(&self) -> Option<coding::Vorbis> {
        match self.coding {
            Coding::Vorbis(head) => head,
            _ => None,
        }
    }

    /// What its positions count, if that is known.
    pub(crate) fn clock(&self) -> Option<Clock> {
        self.coding.clock()
    }

    /// Whether a packet that comes after the first `count` ones and starts with `start` is one more header.
    pub(crate) fn is_header(&self, count: u64, start: &[u8]) -> bool {
        self.coding.is_header(count, start)
    }

    const fn is_track(&self) -> bool {
        !matches!(self.coding, Coding::Skeleton)
    }

    /// When it starts, by its own positions. More sound than there is time for doesn't start before zero.
    fn moment(&self) -> Option<Moment> {
        Some(Moment::new(self.start?.max(0), self.coding.clock()?))
    }

    /// The track that it is. `first` is what counts as zero, if that is not where positions start.
    fn track(&self, index: u32, first: Option<Moment>) -> Track {
        let start = self.moment().and_then(|start| match first {
            None => Some(start),
            Some(first) if first.clock == start.clock => {
                Some(Moment::new(start.ticks - first.ticks, start.clock))
            }
            Some(first) => {
                let after = start.nanoseconds() - first.nanoseconds();
                let ticks = i64::try_from(after).ok()?;
                Some(Moment::new(ticks, Clock::NANOSECONDS))
            }
        });
        Self::describe(index, &self.coding, self.name(), start, self.length())
    }

    /// A complete stream made by the converter starts at position zero.
    pub(crate) fn opus_track(head: media_opus::Head, samples: u64) -> Track {
        let clock = Clock::per_second(media_opus::RATE);
        Self::describe(
            0,
            &Coding::Opus(Ok(head)),
            "OpusHead".into(),
            Some(Moment::new(0, clock)),
            Some(Span::new(samples, clock)),
        )
    }

    fn describe(
        index: u32,
        coding: &Coding,
        stored_name: String,
        start: Option<Moment>,
        length: Option<Span>,
    ) -> Track {
        Track {
            index,
            kind: coding.kind(),
            setups: vec![Setup {
                codec: coding.codec(),
                stored_name,
                codec_string: coding.codec_string().map(Into::into),
                packing: Packing::Whole,
                external: false,
                picture: coding.picture(),
                sound: coding.sound(),
            }],
            language: None,
            name: None,
            start,
            length: length.map(Length::Declared),
            frame_rate: coding.frame_rate(),
        }
    }

    /// What its first packet starts with, as far as that is text.
    fn name(&self) -> String {
        let first = &self.first[..self.first.len().min(Self::NAME)];
        let text = first
            .iter()
            .skip_while(|byte| !byte.is_ascii_graphic())
            .take_while(|byte| byte.is_ascii_graphic());
        text.map(|&byte| char::from(byte)).collect()
    }

    /// From its first sound to its last, less what is not to be played.
    fn length(&self) -> Option<Span> {
        let start = self.start?;
        let end = i64::try_from(self.end?.position).ok()?;
        let first = if matches!(self.coding, Coding::Vorbis(_)) {
            start.max(0)
        } else {
            start.checked_add(self.coding.skip().into())?
        };
        let ticks = u64::try_from(end.checked_sub(first)?).unwrap_or(0);
        (end >= start).then_some(Span::new(ticks, self.coding.clock()?))
    }

    /// Notes if it can't end where it says.
    fn check_end(&self, notes: &mut Notes) {
        let Some((start, end)) = self.start.zip(self.end) else {
            return;
        };
        // RFC 7845, section 4.5. One that was cut off may have ended before anything could be heard.
        let skip = if end.is_last { self.coding.skip() } else { 0 };
        let least = start.saturating_add(skip.into());
        if i64::try_from(end.position).map_or(true, |position| position < least) {
            notes.ogg(end.at, OggFault::Position);
        }
    }
}

impl OggFault {
    fn skipped(skipped: &Skipped) -> Fault {
        let range = &skipped.range;
        Fault::Ogg {
            at: range.start,
            kind: Self::Skipped {
                size: range.end - range.start,
                reason: skipped.reason,
            },
        }
    }
}

impl Opening {
    /// Bytes at the start of a packet that tell a header from sound.
    const START: u64 = 8;

    /// The most bytes of the first packet that are kept. None of a codec that is known here has as many.
    const MOST_FIRST: u64 = 1 << 10;

    const fn new(stream: Stream) -> Self {
        Self {
            stream: OggStream {
                stream,
                first: Vec::new(),
                start: None,
                end: None,
                coding: Coding::Other,
            },
            packets: 0,
            sounds: 0,
            lengths: Lengths::after(None),
            vorbis: None,
            has_skipped: false,
            is_done: false,
        }
    }

    /// Takes the next page of this stream.
    fn add(
        &mut self,
        page: &Page,
        input: &mut Input<'_>,
        notes: &mut Notes,
    ) -> Result<(), ErrorKind> {
        let is_after_loss = page.is_after_gap || page.is_after_broken;
        if is_after_loss && self.packets == 1 && self.has_skipped {
            // The second packet was in what was passed over, or a part of it was.
            self.packets = 2;
        } else {
            self.lengths.is_after_loss |= is_after_loss;
        }
        if is_after_loss && !self.is_done && self.vorbis.take().is_some() {
            self.is_done = true;
            notes.ogg(page.range.start, OggFault::Position);
        }
        for packet in &page.packets {
            if self.packets == 0 {
                self.begin(packet, input, notes)?;
            } else if !self.is_done {
                self.go_on(packet, input, notes)?;
            }
            self.packets += 1;
        }
        if self.packets == 0 {
            // The first packet has to end on the first page.
            self.packets = 1;
            self.is_done = true;
            notes.ogg(self.stream.stream.at, OggFault::Header);
        }
        if !self.is_done {
            if page.is_last
                && matches!(self.stream.coding, Coding::Vorbis(Some(_)))
                && self.vorbis.is_none()
            {
                self.is_done = true;
                notes.ogg(page.range.start, OggFault::VorbisSetup);
            } else if self.sounds > 0
                && let Some(position) = page.position
            {
                // A priming packet alone contributes no samples and cannot establish
                // an offset. Keep looking after its zero granule unless it ends the stream.
                if !matches!(self.vorbis, Some((_, _, 0))) || position != 0 || page.is_last {
                    self.is_done = true;
                    self.stream.start = self.start(position, page, notes);
                }
            }
        }
        Ok(())
    }

    /// Finds out what the stream holds.
    fn begin(
        &mut self,
        packet: &Payload,
        input: &mut Input<'_>,
        notes: &mut Notes,
    ) -> io::Result<()> {
        let stream = &mut self.stream;
        stream.first = input.start_of(packet, Self::MOST_FIRST)?;
        stream.coding = Coding::of(&stream.first);
        self.is_done = matches!(stream.coding, Coding::Other | Coding::Skeleton);
        let at = stream.stream.at;
        if stream.coding.is_damaged() {
            notes.ogg(at, OggFault::Header);
        }
        if !stream.is_track() {
            notes.not_read("Skeleton".into(), at);
        }
        Ok(())
    }

    /// Takes a packet that is not the first.
    fn go_on(
        &mut self,
        packet: &Payload,
        input: &mut Input<'_>,
        notes: &mut Notes,
    ) -> io::Result<()> {
        let start = input.start_of(packet, Self::START)?;
        let at = packet.ranges().next().map_or(0, |piece| piece.start);
        let coding = &self.stream.coding;
        if self.sounds == 0 && self.vorbis.is_none() && coding.is_header(self.packets, &start) {
            if let Coding::Vorbis(Some(head)) = coding
                && start.starts_with(b"\x05vorbis")
            {
                let size = packet.stored_len();
                if size <= Modes::MAX_BYTES {
                    let setup = input.start_of(packet, size)?;
                    self.vorbis = Modes::read(&setup, head.channels).map(|modes| (modes, 0, 0));
                }
                if self.vorbis.is_none() {
                    self.is_done = true;
                    notes.ogg(at, OggFault::VorbisSetup);
                }
            }
            if let Some(name) = coding.name_of(&start) {
                notes.not_read(name.into(), at);
            }
            return Ok(());
        }
        if let Coding::Vorbis(Some(head)) = coding {
            let Some((modes, previous, samples)) = &mut self.vorbis else {
                self.is_done = true;
                notes.ogg(at, OggFault::VorbisSetup);
                return Ok(());
            };
            if let Some(block) = modes.block(&start, head.short, head.block) {
                if *previous != 0 {
                    *samples = samples.saturating_add(u64::from((*previous + block) / 4));
                }
                *previous = block;
            } else {
                self.is_done = true;
                notes.ogg(at, OggFault::VorbisBlock);
            }
        }
        self.sounds += 1;
        if coding.clock().is_none() {
            // Nothing more can be known of it.
            self.is_done = true;
        }
        if let Coding::Opus(Ok(_)) = coding {
            if self.packets == 1 {
                notes.ogg(at, OggFault::NoTags);
            }
            let samples = Packet::samples_of(&start);
            self.lengths.add(samples.as_ref().ok().copied());
            if let Err(error) = samples {
                notes.ogg(at, OggFault::Packet(error));
            }
        }
        Ok(())
    }

    /// Where the first sound starts, if what there is up to the end of `page` ends at `position`.
    fn start(&self, position: u64, page: &Page, notes: &mut Notes) -> Option<i64> {
        let coding = &self.stream.coding;
        if let Coding::Opus(_) = coding {
            let position = i64::try_from(position).ok();
            let start = position.map(|end| self.lengths.start(end, page.is_last));
            if start.is_none_or(|start| start < 0) {
                notes.ogg(page.range.start, OggFault::Position);
            }
            start
        } else if matches!(coding, Coding::Vorbis(_)) {
            let (_, _, samples) = self.vorbis.as_ref()?;
            if *samples == 0 {
                if position != 0 {
                    notes.ogg(page.range.start, OggFault::Position);
                }
                return (position == 0).then_some(0);
            }
            // Appendix A.2. A negative offset on the first audio page trims the
            // front. When that page also ends the stream, treat it as end trim.
            let start = i64::try_from(position)
                .ok()
                .zip(i64::try_from(*samples).ok())
                .and_then(|(end, samples)| end.checked_sub(samples));
            if start.is_none() {
                notes.ogg(page.range.start, OggFault::Position);
            }
            start.map(|start| if page.is_last { start.max(0) } else { start })
        } else {
            (position <= coding.most_ticks(self.sounds)?).then_some(0)
        }
    }
}
