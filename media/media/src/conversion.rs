//! A new file whose sound is stored in another way than that of its source.

mod form;
mod frames;
mod opus;
mod pcm;
mod pieces;
mod sequence;
mod timeline;
mod vorbis;

use std::io::{self, Write};
use std::mem;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crypto_legacy::digest::md5::Md5;
use media_flac::{ChannelMask, StreamInfo};
use media_types::{Clock, Span};
use media_wav::Format as WavFormat;

use self::form::{Form, Maker};
use self::frames::Frames;
use self::pcm::Decoded;
use self::sequence::{Coding, Player, Sequence};
use self::timeline::{Format as Samples, Piece, Timeline};
use crate::exact::Exact;
use crate::input::Input;
use crate::new_file::NewFile;
use crate::origin::{Origin, Reading};
use crate::scan::Scan;
use crate::splice::{FromMatroska, FromOgg, Splice};
use crate::{
    Action, Caveat, Container, Error, ErrorKind, Flac, Kind, Matroska, Mp4, Note, Ogg, OggStream,
    Refusal, Selection, Source, Stored, Track, Wav,
};

/// A new file that is worked out to the last sample and not written yet, with sound that is decoded for it.
///
/// `Display` says what will be in it, in the same lines as for a [`Plan`](crate::Plan), and what is not as one
/// might expect. `To` is the path it is to have, or only what kind of file it is to be: see
/// [`Source::convert_as`].
#[derive(Clone, Debug)]
#[must_use = "nothing is written until it is run"]
pub struct Conversion<To = PathBuf> {
    to: To,
    pub(crate) from: Origin,

    /// The new file, for showing it.
    pub(crate) new: Origin,

    sound: Stretch,

    /// Size of the source.
    len: u64,

    form: Form,
    track: Track,
    range: Option<Range<Duration>>,

    /// Whether the end of `range` is that of the source.
    pub(crate) to_end: bool,

    caveats: Vec<Caveat>,
}

/// Which sound of the source goes into the new file.
#[derive(Clone, Debug)]
enum Stretch {
    /// Some of a FLAC file, and what was asked for of it. That is not to the sample.
    File(Flac, Option<(Duration, Option<Duration>)>),

    /// Some of a track.
    Track(Sequence),

    /// A continuous Ogg Vorbis stream.
    Vorbis(Box<vorbis::Audio>),
}

/// Goes through what is to be in the new file.
enum Playing<'a> {
    File(Playback),
    Track(Player<'a>),
    Vorbis(Box<vorbis::Playback<'a>>),
}

/// Goes through a FLAC file.
struct Playback {
    frames: Frames,
    timeline: Timeline,
}

/// What one time through the source tells about it.
#[derive(Default)]
struct Found {
    /// Where there is silence for want of sound: from which sample on, and how many.
    gaps: Vec<(u64, u64)>,

    /// How many more gaps there are.
    more_gaps: u64,

    /// Whether the samples are not those that the source has the checksum of.
    is_other_sound: bool,
}

/// Bytes to have in memory before they are written.
const BUFFER: usize = 1 << 18;

/// Gaps to name one by one.
const GAPS: usize = 1000;

impl Stretch {
    /// Starts to go through it. `file` is the source, of `len` bytes.
    fn play(&self, len: u64, file: Reading) -> Result<Playing<'_>, ErrorKind> {
        Ok(match self {
            Self::File(stored, asked) => Playing::File(Playback::new(stored, len, *asked, file)),
            Self::Track(sequence) => Playing::Track(sequence.play(len, file)),
            Self::Vorbis(audio) => Playing::Vorbis(Box::new(audio.play(len, file)?)),
        })
    }
}

impl Playing<'_> {
    /// Decodes the next samples, and says what of them goes into the new file. `None` if nothing more does.
    fn next(&mut self) -> Result<Option<Piece>, ErrorKind> {
        match self {
            Self::File(playback) => playback.next(),
            Self::Track(player) => player.next(),
            Self::Vorbis(player) => player.next(),
        }
    }

    /// How many samples of the new file there are until now.
    const fn taken(&self) -> u64 {
        match self {
            Self::File(playback) => playback.timeline.taken(),
            Self::Track(player) => player.taken,
            Self::Vorbis(player) => player.written,
        }
    }

    /// Has `maker` put these of the samples that were decoded last into `buffer`.
    fn put(
        &self,
        taken: Range<usize>,
        maker: &mut Maker,
        buffer: &mut Vec<u8>,
    ) -> Result<(), ErrorKind> {
        match self {
            Self::File(playback) => {
                let channels = playback.frames.block().channels();
                maker.put(channels.map(|samples| &samples[taken.clone()]), buffer)
            }
            Self::Track(player) => maker.put(player.channels(taken), buffer),
            Self::Vorbis(player) => maker.put(player.pcm.channels(taken), buffer),
        }
    }

    /// What it reads from.
    const fn reading(&self) -> &Reading {
        match self {
            Self::File(playback) => playback.frames.reading(),
            Self::Track(player) => player.reading(),
            Self::Vorbis(player) => player.reading(),
        }
    }
}

impl Playback {
    fn new(
        stored: &Flac,
        len: u64,
        asked: Option<(Duration, Option<Duration>)>,
        file: Reading,
    ) -> Self {
        Self {
            frames: Frames::new(stored, len, file),
            timeline: Timeline::new(stored.info, asked),
        }
    }

    /// Decodes the next frame, and says what of it goes into the new file. `None` if nothing more does.
    fn next(&mut self) -> Result<Option<Piece>, ErrorKind> {
        if self.timeline.is_done() {
            return Ok(None);
        }
        let header = self.frames.next()?;
        header
            .map(|header| self.timeline.place(&header))
            .transpose()
    }

    /// Goes through all of it once, to learn how much there is.
    fn survey(&mut self, expected: Option<[u8; 16]>) -> Result<Found, ErrorKind> {
        let mut found = Found::default();
        let mut digest = expected.map(|_| Md5::new());
        let mut bytes = Vec::new();
        while let Some(piece) = self.next()? {
            if piece.silence > 0 {
                let sound = piece.taken.end - piece.taken.start;
                let before = self.timeline.taken() - sound as u64 - piece.silence;
                if found.gaps.len() < GAPS {
                    found.gaps.push((before, piece.silence));
                } else {
                    found.more_gaps += 1;
                }
            }
            if let Some(digest) = &mut digest {
                bytes.clear();
                self.frames.block().put_md5_input(&mut bytes);
                // It takes 2^61 bytes, which no file holds.
                digest.update(&bytes).map_err(io::Error::other)?;
            }
        }
        let timeline = &self.timeline;
        if timeline.format().is_none() {
            let is_damaged = self.frames.rest.is_some_and(|rest| rest.has_frames);
            return Err(if is_damaged {
                ErrorKind::refused(None, Refusal::TooDamaged)
            } else {
                ErrorKind::NoFrames
            });
        }
        if timeline.sound == 0 {
            return Err(ErrorKind::NothingPlays);
        }
        if timeline.is_mostly_missing() {
            return Err(ErrorKind::refused(None, Refusal::TooDamaged));
        }
        // With something missing, the checksum has to be another one.
        let ends_well = !self.frames.rest.is_some_and(|rest| rest.has_frames);
        let is_whole = timeline.missing == 0
            && timeline.first == Some(0)
            && timeline.is_complete().unwrap_or(ends_well);
        let digest = digest.filter(|_| is_whole).map(|digest| {
            let digest = digest.finalize();
            digest.into_bytes()
        });
        found.is_other_sound = digest.is_some_and(|digest| Some(digest) != expected);
        Ok(found)
    }

    /// Whatever may surprise about the new file, but for what was not read of the source.
    fn caveats(&self, source: &Source, stored: &Flac, found: &Found) -> Vec<Caveat> {
        let (frames, timeline) = (&self.frames, &self.timeline);
        let is_complete = timeline.is_complete();
        let mut caveats = Vec::new();
        let mut trailing = None;
        let mut is_damaged = source.is_damaged() || frames.is_damaged || timeline.first.is_none();
        if let Some(rest) = frames.rest {
            // Damaged frames are lost sound, even after the end that the file declares.
            if rest.has_frames || is_complete == Some(false) {
                is_damaged = true;
            } else if frames.next_file != Some(rest.at) {
                trailing = Some(rest.at);
            }
        }
        if is_damaged {
            caveats.push(Caveat::Damaged);
        }
        let Some(format) = timeline.format() else {
            return caveats;
        };
        let time = |samples| Span::new(samples, Clock::per_second(format.rate)).to_duration();
        // A piece of a stream counts from the start of that. It may not say how long it is, and then misses nothing
        // unless it starts with something damaged.
        let samples = stored.info.samples;
        let samples = samples.unwrap_or(if frames.starts_damaged { u64::MAX } else { 0 });
        let late = timeline.first.filter(|first| (1..samples).contains(first));
        caveats.extend(late.map(|first| Caveat::StartsLate {
            track: 0,
            by: time(first),
        }));
        if frames.has_ended && is_complete == Some(false) {
            caveats.push(Caveat::CutShort { track: 0 });
        }
        if found.is_other_sound {
            caveats.push(Caveat::OtherSound);
        }
        caveats.extend(found.gaps.iter().map(|&(at, length)| Caveat::Silence {
            at: time(at),
            length: time(length),
        }));
        caveats.extend(trailing.map(|at| Caveat::Trailing { at }));
        caveats.extend(frames.next_file.map(|at| Caveat::AnotherFile { at }));
        let mut more = found.more_gaps;
        for note in source.notes() {
            match note {
                Note::More { count } => more += count,
                note => caveats.extend(note.clone().lost()),
            }
        }
        caveats.extend((more > 0).then_some(Caveat::More { count: more }));
        caveats
    }
}

impl Conversion<Container> {
    /// Works out the part of a file that `selection` says.
    pub(crate) fn new(selection: &Selection<'_>, to: Container) -> Result<Self, Error> {
        let source = selection.source();
        let conversion = match source.stored() {
            _ if !Form::is_made(to) => Err(ErrorKind::OtherConversion),
            Stored::Flac(stored) => Self::of_flac(selection, stored, to),
            Stored::Mp4(stored) => Self::of_mp4(selection, stored, to),
            Stored::Matroska(stored) => Self::of_matroska(selection, stored, to),
            Stored::Wav(stored) => Self::of_wav(selection, stored, to),
            Stored::MpegTs(_) => Err(ErrorKind::OtherFormat(source.format())),
            Stored::Ogg(stored) => Self::of_ogg(selection, stored, to),
            Stored::Jpeg(_) | Stored::Png(_) => Err(ErrorKind::NoSound),
        };
        conversion.map_err(|kind| Error::new(Action::Convert, source.origin().name(), kind))
    }

    fn of_flac(selection: &Selection<'_>, stored: &Flac, to: Container) -> Result<Self, ErrorKind> {
        let source = selection.source();
        // There is only one track, which has to be among those that are asked for.
        selection.indices()?;
        let (from, len, asked) = (source.origin(), source.size(), selection.range);
        let mut playback = Playback::new(stored, len, asked, from.open()?);
        let found = playback.survey(stored.info.md5.filter(|_| asked.is_none()));
        // If the source was changed meanwhile, that explains whatever went wrong.
        from.check(playback.frames.reading())?;
        let found = found?;
        let mut caveats = playback.caveats(source, stored, &found);
        let timeline = &playback.timeline;
        let samples = timeline.format().ok_or(ErrorKind::NoFrames)?;
        let form = Form::new(to, Self::samples(stored, samples), timeline.taken())?;
        caveats.extend(form.resampled(0));
        Ok(Self {
            to,
            from: from.clone(),
            new: Origin::Planned(None),
            sound: Stretch::File(stored.clone(), asked),
            len,
            form,
            track: form.track(),
            range: asked.and_then(|_| timeline.range()),
            to_end: playback.frames.has_ended || timeline.is_at_end(),
            caveats,
        })
    }

    /// The sound of an MP4 or `QuickTime` file.
    fn of_mp4(selection: &Selection<'_>, stored: &Mp4, to: Container) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let index = Self::choose(selection)?;
        let entries = &stored.tracks[index as usize].entries;
        let setups = &source.tracks()[index as usize].setups;
        let codings = entries.iter().zip(setups);
        let codings = codings.map(|(entry, setup)| Coding::of_entry(entry, setup));
        let codings: Vec<_> = codings.collect();
        let lost = Self::left_out(source);
        let mut splice = Splice::of_mp4(stored, source.tracks(), source.size());
        // The decoder of Opus needs some samples to get going. The setup says how many, and so should an edit, but not
        // every program writes that.
        let first = splice.lane(index as usize).packets().next();
        let first = first.and_then(|packet| codings.get(packet.setup as usize)?.as_ref().ok());
        if let Some(skip) = first.and_then(Coding::skip) {
            let is_done = splice.leave_out(index as usize, skip);
            is_done.ok_or(ErrorKind::TimeRange)?;
        }
        let is_damaged = source.is_damaged();
        Self::of_track(selection, index, codings, &splice, is_damaged, lost, to)
    }

    /// The sound of a Matroska or `WebM` file.
    fn of_matroska(
        selection: &Selection<'_>,
        stored: &Matroska,
        to: Container,
    ) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let index = Self::choose(selection)?;
        let refused = |reason| ErrorKind::refused(Some(index), reason);
        let setups = source.tracks()[index as usize].setups.iter();
        let codings = setups.map(|setup| Coding::of_track(&stored.tracks[index as usize], setup));
        let codings: Vec<_> = codings.collect();
        // It has a single one, and only sound that can be decoded has times that can be worked out.
        if let Some(Err(reason)) = codings.first() {
            return Err(refused(reason.clone()));
        }
        let open = || source.origin().open();
        let input = Input::new(open()?, source.size(), Scan::CHUNK);
        let laid_out = FromMatroska { source, stored }.lay_out(&[index], input);
        // If the source was changed meanwhile, that explains whatever went wrong.
        open()?;
        let mut laid_out = laid_out?;
        let notes = mem::take(&mut laid_out.notes).finish();
        let is_damaged = notes.iter().any(|note| matches!(note, Note::Damaged(_)));
        let trailing = laid_out.trailing.map(|at| Caveat::Trailing { at });
        let lost = notes.into_iter().filter_map(Note::lost);
        let lost = trailing.into_iter().chain(lost).collect();
        let splice = laid_out.splice(source);
        let is_damaged = is_damaged || source.is_damaged();
        Self::of_track(selection, index, codings, &splice, is_damaged, lost, to)
    }

    /// The sound of an Ogg file.
    fn of_ogg(selection: &Selection<'_>, stored: &Ogg, to: Container) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let index = Self::choose(selection)?;
        let stream = stored.tracks().nth(index as usize);
        let stream = stream.ok_or(ErrorKind::Changed)?;
        if stream.codec() == crate::Codec::Vorbis {
            return Self::of_vorbis(selection, stream, index, to);
        }
        let coding = Coding::of_stream(stream);
        let coding = coding.map_err(|reason| ErrorKind::refused(Some(index), reason))?;
        let head = coding.head().ok_or(ErrorKind::Changed)?;
        let open = || source.origin().open();
        let input = Input::new(open()?, source.size(), Player::CHUNK);
        let laid_out = FromOgg { source, stored }.lay_out(index, head, input);
        // If the source was changed meanwhile, that explains whatever went wrong.
        open()?;
        let laid_out = laid_out?;
        let lost = Self::left_out(source);
        let splice = laid_out.splice(source);
        let is_damaged = laid_out.is_damaged || source.is_damaged();
        let codings = vec![Ok(coding)];
        let mut conversion =
            Self::of_track(selection, index, codings, &splice, is_damaged, lost, to)?;
        // What comes after a part that was asked for doesn't matter.
        if conversion.range.is_none() || conversion.to_end {
            let next_file = laid_out.next_file.map(|at| Caveat::AnotherFile { at });
            let no_end = (!laid_out.has_ended).then_some(Caveat::NoEnd { track: index });
            let trailing = laid_out.trailing.map(|at| Caveat::Trailing { at });
            let others = trailing.into_iter().chain(next_file).chain(no_end);
            conversion.caveats.extend(others);
        }
        Ok(conversion)
    }

    /// Vorbis playback uses its granule-trimmed sample range and the shared PCM writers.
    fn of_vorbis(
        selection: &Selection<'_>,
        stream: &OggStream,
        index: u32,
        to: Container,
    ) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let from = source.origin();
        let len = source.size();
        let input = Input::new(from.open()?, len, Player::CHUNK);
        let audio = vorbis::Audio::scan(stream, input);
        from.open()?;
        let mut audio = audio?;
        let rate = audio.format.rate;
        let track = &source.tracks()[index as usize];
        let start = track
            .start
            .and_then(|start| Exact::new(start.ticks, start.clock))
            .unwrap_or(Exact::ZERO);
        let asked = Exact::ZERO.samples_in(selection.range, rate);
        let delay = start
            .ticks_of(Clock::per_second(rate))
            .ok_or(ErrorKind::TimeRange)?;
        let delay = u64::try_from(delay).map_err(|_| ErrorKind::TimeRange)?;
        let visible = audio.visible.end - audio.visible.start;
        let end = delay.checked_add(visible).ok_or(ErrorKind::TimeRange)?;
        let taken = asked.start.min(end)..asked.end.min(end);
        let first_audio = taken.start.max(delay);
        if first_audio >= taken.end {
            return Err(ErrorKind::NothingPlays);
        }
        audio.leading = first_audio - taken.start;
        audio.taken =
            audio.visible.start + (first_audio - delay)..audio.visible.start + (taken.end - delay);
        let form = Form::new(to, audio.format, taken.end - taken.start)?;
        let time = |sample| Span::new(sample, Clock::per_second(rate)).to_duration();
        let mut caveats = Self::left_out(source);
        if audio.leading != 0 {
            caveats.push(Caveat::Pause {
                at: Duration::ZERO,
                length: time(audio.leading),
            });
        }
        caveats.extend(form.resampled(index));
        caveats.extend(
            selection
                .indices()?
                .into_iter()
                .filter(|&other| other != index)
                .map(|other| Caveat::NotSound {
                    track: other,
                    kind: source.tracks()[other as usize].kind,
                }),
        );
        Ok(Self {
            to,
            from: from.clone(),
            new: Origin::Planned(None),
            track: form.track(),
            sound: Stretch::Vorbis(Box::new(audio)),
            len,
            form,
            range: selection.range.map(|_| time(taken.start)..time(taken.end)),
            to_end: taken.end == end,
            caveats,
        })
    }

    /// What was noted of the source and is not in the new file, if that is not said in another way.
    fn left_out(source: &Source) -> Vec<Caveat> {
        let trailing = source.notes().iter().filter_map(|note| match *note {
            Note::Trailing { at } => Some(Caveat::Trailing { at }),
            _ => None,
        });
        let lost = source.notes().iter().cloned().filter_map(Note::lost);
        trailing.chain(lost).collect()
    }

    /// The samples of a WAV file. All are as long as each other, so nothing has to be decoded to find them.
    fn of_wav(selection: &Selection<'_>, stored: &Wav, to: Container) -> Result<Self, ErrorKind> {
        let source = selection.source();
        // There is only one track, which has to be among those that are asked for.
        selection.indices()?;
        let refused = |reason| ErrorKind::refused(None, reason);
        let coding = Coding::of_wav(stored, &source.tracks()[0].setups[0]).map_err(refused)?;
        let there = stored.samples().filter(|&samples| samples > 0);
        let (Some(there), Some(data)) = (there, &stored.data) else {
            return Err(ErrorKind::NoFrames);
        };
        let rate = stored.format.rate;
        let asked = Exact::ZERO.samples_in(selection.range, rate);
        let taken = asked.start.min(there)..asked.end.min(there);
        if taken.is_empty() {
            return Err(ErrorKind::NothingPlays);
        }
        let from = source.origin();
        from.open()?;

        let sequence = Sequence::of_samples(coding, data.body.start, taken.clone());
        let form = Form::new(to, sequence.format, sequence.samples)?;
        let time = |sample| Exact::new(sample, Clock::per_second(rate)).map(Exact::duration);
        let range = time(taken.start).zip(time(taken.end));
        let (start, end) = range.ok_or(ErrorKind::TimeRange)?;

        let mut caveats = Vec::new();
        // Whether it matters that the file is cut short depends on what was asked for.
        let is_damaged = source.notes().iter().any(Wav::is_damage);
        caveats.extend(is_damaged.then_some(Caveat::Damaged));
        let is_short = |note: &Note| matches!(note, Note::CutShort { .. });
        let is_short = asked.end > there && source.notes().iter().any(is_short);
        caveats.extend(is_short.then_some(Caveat::CutShort { track: 0 }));
        let stated = stored.format.valid_bits();
        let counted = stated.filter(|&counted| counted < sequence.format.bits);
        caveats.extend(counted.map(|counted| Caveat::SampleSize {
            counted,
            stored: sequence.format.bits,
        }));
        let is_assumed = form.assumes_speakers();
        caveats.extend(is_assumed.then_some(Caveat::SpeakersAssumed { track: 0 }));
        caveats.extend(form.resampled(0));
        caveats.extend(Self::left_out(source));
        Ok(Self {
            to,
            from: from.clone(),
            new: Origin::Planned(None),
            track: form.track(),
            sound: Stretch::Track(sequence),
            len: source.size(),
            form,
            range: selection.range.map(|_| start..end),
            to_end: taken.end == there,
            caveats,
        })
    }

    /// The only track with sound among those that are asked for.
    fn choose(selection: &Selection<'_>) -> Result<u32, ErrorKind> {
        let tracks = selection.source().tracks();
        let is_sound = |index: &u32| tracks[*index as usize].kind == Kind::Audio;
        let sound: Vec<_> = selection.indices()?.into_iter().filter(is_sound).collect();
        match sound[..] {
            [index] => Ok(index),
            [] if tracks.iter().any(|track| track.kind == Kind::Audio) => Err(ErrorKind::NoSound),
            [] => Err(ErrorKind::NoTrackOf(Kind::Audio)),
            _ => Err(ErrorKind::SeveralTracks(sound)),
        }
    }

    /// The sound of the track with this index, whose packets have these codings, by when `splice` plays it. `lost` is
    /// what the new file has nothing of besides.
    fn of_track(
        selection: &Selection<'_>,
        index: u32,
        codings: Vec<Result<Coding, Refusal>>,
        splice: &Splice<'_>,
        is_damaged: bool,
        lost: Vec<Caveat>,
        to: Container,
    ) -> Result<Self, ErrorKind> {
        let source = selection.source();
        let (from, len) = (source.origin(), source.size());
        let start = splice.start.ok_or(ErrorKind::TimeRange)?;
        let cut = splice.asked(selection.range)?;
        let lane = splice.lane(index as usize);
        let is_enabled = lane.enabled;
        let input = Input::new(from.open()?, len, Player::CHUNK);
        let made = Sequence::new(lane, codings, start, cut, input);
        // If the source was changed meanwhile, that explains whatever went wrong.
        from.open()?;
        let (sequence, found) = made.map_err(|kind| kind.of_track(index))?;
        let form = Form::new(to, sequence.format, sequence.samples);
        let form = form.map_err(|kind| kind.of_track(index))?;
        let range = cut.map(|cut| splice.range(cut, &[index])).transpose()?;
        let (range, to_end) = range.unzip();

        let mut caveats = Vec::new();
        if is_damaged || found.is_damaged {
            caveats.push(Caveat::Damaged);
        }
        let tracks = source.tracks();
        let others = selection
            .indices()?
            .into_iter()
            .filter(|&other| other != index);
        caveats.extend(others.map(|track| Caveat::NotSound {
            track,
            kind: tracks[track as usize].kind,
        }));
        caveats.extend((!is_enabled).then_some(Caveat::Disabled { track: index }));
        found.tell(index, sequence.format.rate, &mut caveats);
        let is_assumed = form.assumes_speakers();
        caveats.extend(is_assumed.then_some(Caveat::SpeakersAssumed { track: index }));
        caveats.extend(form.resampled(index));
        let track = &tracks[index as usize];
        let described = [
            (track.name.is_some(), "track name"),
            (track.language.is_some(), "track language"),
        ];
        let described = described.into_iter().filter(|&(is_known, _)| is_known);
        caveats.extend(described.map(|(_, name)| Caveat::NotCopied {
            name: name.into(),
            count: 1,
        }));
        let mut more = found.more;
        for caveat in lost {
            match caveat {
                Caveat::More { count } => more += count,
                caveat => caveats.push(caveat),
            }
        }
        caveats.extend((more > 0).then_some(Caveat::More { count: more }));
        Ok(Self {
            to,
            from: from.clone(),
            new: Origin::Planned(None),
            track: form.track(),
            sound: Stretch::Track(sequence),
            len,
            form,
            range,
            to_end: to_end.unwrap_or(false),
            caveats,
        })
    }

    /// What a new file is to say about samples like these.
    fn samples(stored: &Flac, samples: Samples) -> WavFormat {
        let told = stored
            .speakers
            .filter(|_| samples.channels == stored.info.channels);
        let speakers = told.or_else(|| ChannelMask::usual(samples.channels));
        WavFormat {
            rate: samples.rate,
            channels: samples.channels.into(),
            bits: samples.bits,
            speakers: speakers.map(|speakers| speakers.0),
        }
    }

    /// The same conversion for a file at `path`, whatever its name ends in.
    ///
    /// # Errors
    /// If there is a file already.
    pub fn named(self, path: impl Into<PathBuf>) -> Result<Conversion, Error> {
        let to = path.into();
        let free = NewFile::check_free(&to);
        free.map_err(|kind| Error::new(Action::Write, &to, kind))?;
        Ok(Conversion {
            new: Origin::Planned(Some(to.clone())),
            to,
            from: self.from,
            sound: self.sound,
            len: self.len,
            form: self.form,
            track: self.track,
            range: self.range,
            to_end: self.to_end,
            caveats: self.caveats,
        })
    }

    /// Writes the new file to `out`, such as a pipe or a connection. It is written from its first byte to its last
    /// without going back. To have it under a name, [`named`](Self::named) and [`run`](Conversion::run) are better,
    /// as they leave nothing behind if something fails.
    ///
    /// # Errors
    /// If the source was changed since it was opened, or something can't be read or written. `out` may have some
    /// of the file by then. Whether the source was changed while this was reading it is only known at the end.
    ///
    /// A FLAC file has a checksum of its sound at the start, and how large its frames are. Both are only known at the
    /// end, when `out` is past that, so they are left out here. [`Conversion::run`] puts them in.
    pub fn write(&self, out: impl Write) -> Result<(), Error> {
        // What is only known now can't be put at the start any more.
        self.copy(out, self.new.name()).map(|_| ())
    }
}

impl<To> Conversion<To> {
    /// The only track of the new file.
    #[must_use]
    pub const fn track(&self) -> &Track {
        &self.track
    }

    /// Exact bytes for WAV and Ogg Opus, including headers and padding. For FLAC
    /// the size is unknown until the samples have been encoded.
    #[must_use]
    pub fn size(&self) -> Option<u64> {
        self.form.size()
    }

    /// What time of the source it plays, if only part of it was asked for. That is to the nearest sample, and here
    /// to the nearest nanosecond.
    #[must_use]
    pub const fn range(&self) -> Option<&Range<Duration>> {
        self.range.as_ref()
    }

    /// What is not as one might expect.
    #[must_use]
    pub fn caveats(&self) -> &[Caveat] {
        &self.caveats
    }

    /// What kind of file it is, for people.
    pub(crate) fn kind(&self) -> &'static str {
        self.form.name()
    }

    /// Writes the whole file to `out`, which errors call `to`. For a FLAC file it also gives what belongs at
    /// [`StreamInfo::AT`], where only what was known beforehand is.
    fn copy(&self, mut out: impl Write, to: &Path) -> Result<Option<[u8; 34]>, Error> {
        let writing = |error: io::Error| Error::new(Action::Write, to, error);
        let reading = |kind: ErrorKind| {
            // All of it could be read and converted before.
            let kind = match kind {
                ErrorKind::Io(error) if error.kind() != io::ErrorKind::UnexpectedEof => {
                    error.into()
                }
                ErrorKind::Refused {
                    reason: Refusal::OpusEncode(_) | Refusal::OggPage(_),
                    ..
                } => return Error::new(Action::Write, to, kind),
                _ => ErrorKind::Changed,
            };
            Error::new(Action::Convert, self.from.name(), kind)
        };
        let changed = || reading(ErrorKind::Changed);
        let source = self.from.open().map_err(reading)?;
        let mut playing = self.sound.play(self.len, source).map_err(reading)?;
        let mut buffer = Vec::new();
        let mut maker = self.form.make(&mut buffer).map_err(reading)?;
        while let Some(piece) = playing.next().map_err(reading)? {
            // The header says how many there are, so there can't be more.
            if playing.taken() > self.form.samples() {
                return Err(changed());
            }
            let mut silence = piece.silence;
            while silence > 0 {
                let part = usize::try_from(silence).map_or(BUFFER, |left| left.min(BUFFER));
                maker.put_silence(part, &mut buffer).map_err(reading)?;
                out.write_all(&buffer).map_err(writing)?;
                buffer.clear();
                silence -= part as u64;
            }
            // Those that are not taken can be of another format.
            if piece.taken.is_empty() {
                continue;
            }
            let put = playing.put(piece.taken, &mut maker, &mut buffer);
            put.map_err(reading)?;
            if buffer.len() >= BUFFER {
                out.write_all(&buffer).map_err(writing)?;
                buffer.clear();
            }
        }
        if playing.taken() != self.form.samples() {
            return Err(changed());
        }
        let info = maker.finish(&mut buffer).map_err(reading)?;
        out.write_all(&buffer).map_err(writing)?;
        out.flush().map_err(writing)?;
        self.from.check(playing.reading()).map_err(reading)?;
        Ok(info)
    }
}

impl Conversion {
    /// The same as [`Conversion::new`], for a file whose name says what it is to be.
    pub(crate) fn at(selection: &Selection<'_>, to: &Path) -> Result<Self, Error> {
        let container = Container::of_new(to)?;
        Conversion::new(selection, container)?.named(to)
    }

    /// Writes the new file. It appears under its name only once it is complete. Until then it is a hidden file
    /// next to that, which is removed if anything fails, but not if the program is killed.
    ///
    /// # Errors
    /// If there is a file of that name by now, the source was changed since it was opened, or something can't
    /// be read or written. It can be run again then.
    pub fn run(&self) -> Result<(), Error> {
        let new = NewFile::at(&self.to)?;
        if let Some(info) = self.copy(new.file(), &self.to)? {
            new.put_at(StreamInfo::AT as u64, &info)?;
        }
        new.keep()
    }
}
