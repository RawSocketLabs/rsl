//! Reading MP4 and `QuickTime` files.

use std::collections::BTreeMap;
use std::ops::Range;

use media_isobmff::{
    Code, Entry, Error, ErrorKind as Wrong, Event, FileType, Movie, Reader, Samples, Step, Stretch,
    Track as Mp4Track,
};
use media_types::{Clock, Edit, Span};

use crate::codec_string::CodecString;
use crate::input::Input;
use crate::note::Notes;
use crate::{
    Codec, Coverage, ErrorKind, Fault, Format, FrameRate, Kind, Length, Moment, Note, Picture,
    Refusal, Setup, Sound, Track,
};

/// An MP4 or `QuickTime` file as it is stored.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Mp4 {
    /// Which specifications it says it follows. The oldest files do not.
    pub file_type: Option<FileType>,

    /// Facts about all of it.
    pub movie: Movie,

    /// Its tracks, with their edits and codec setup.
    pub tracks: Vec<Mp4Track>,

    /// What gives the packets of the tracks: all that `moov` describes, a track at a time, then those of
    /// each fragment.
    pub samples: Vec<Samples>,

    /// How many atoms of each name were not read, besides those in `moov`.
    pub(crate) outside: BTreeMap<String, u64>,

    /// Nonempty top-level media data bodies in file order. Inspection
    /// continues without this index if there are too many to retain.
    media: Option<Vec<Range<u64>>>,

    /// Metadata outside the movie that can independently affect playback.
    /// Retain its presence even after the human-readable notes fill up.
    pub(crate) other_metadata: bool,
}

impl Mp4 {
    /// At most one MiB of byte ranges for checking packet destinations.
    const MAX_MEDIA_RANGES: usize = 65_536;

    /// Complete tracks starting at zero can round up to the next movie
    /// tick. Only an unselected track can extend the movie beyond them.
    pub(crate) fn covers_presentation(
        &self,
        track: &Mp4Track,
        ticks: u64,
        companion: Option<Span>,
    ) -> bool {
        let movie_ticks = |span: Span| {
            let n = u128::from(span.ticks) * u128::from(self.movie.clock.ticks_per_second());
            n.div_ceil(u128::from(span.clock.ticks_per_second()))
        };
        let track_end = movie_ticks(Span::new(ticks, track.timing.clock));
        let longest = track_end.max(companion.map_or(0, movie_ticks));
        let complete = self.tracks.len() == 1 + usize::from(companion.is_some());
        for (duration, end, exact) in [
            (self.movie.duration, longest, complete),
            (self.movie.fragment_duration, longest, complete),
            (track.presentation_duration, track_end, true),
        ] {
            if let Some(ticks @ 1..) = duration {
                let declared = u128::from(ticks);
                if declared < end || (exact && declared != end) {
                    return false;
                }
            }
        }
        true
    }

    /// Count samples for clear delivery. The entry alone does not tell
    /// us about protection information on the track or its fragments.
    pub(crate) fn clear_sample_count(&self, track: u32) -> Result<u64, ErrorKind> {
        let header = &self.tracks[track as usize];
        let samples = self.samples.iter().filter(|s| s.track == track);
        if header.sample_encryption || samples.clone().any(|s| s.sample_encryption) {
            return Err(ErrorKind::refused(Some(track), Refusal::Encrypted));
        }

        // Auxiliary sample data can carry protection information even
        // without a sample encryption box. We cannot interpret it here.
        let mut extras = samples.clone().flat_map(|s| &s.other).chain(&header.other);
        if extras.any(|atom| {
            matches!(atom.parent, Some(Code::STBL | Code::TRAF))
                && matches!(atom.code, Code::SAIZ | Code::SAIO)
        }) {
            return Err(ErrorKind::refused(Some(track), Refusal::Packed));
        }
        Ok(samples.fold(0_u64, |n, s| n.saturating_add(s.sample_count())))
    }

    /// Payload budget for a copied track. The top-level bodies are disjoint
    /// and contained in this file, so their total cannot exceed its size.
    pub(crate) fn media_bytes(&self) -> Option<u64> {
        Some(
            self.media
                .as_ref()?
                .iter()
                .map(|body| body.end - body.start)
                .sum(),
        )
    }

    /// Whether the entire nonempty sample is in a single media data body.
    /// Do not trust offsets into atom headers or other metadata.
    pub(crate) fn contains_media(&self, sample: &Range<u64>) -> bool {
        let Some(media) = &self.media else {
            return false;
        };
        let index = media.partition_point(|r| r.end <= sample.start);
        media.get(index).is_some_and(|body| {
            !sample.is_empty() && body.start <= sample.start && sample.end <= body.end
        })
    }

    /// Metadata containers that can carry playback instructions separately
    /// from the movie, including inside a track fragment.
    fn playback_metadata(code: Code) -> bool {
        matches!(&code.0, b"udta" | b"meta" | b"ilst" | b"----")
    }

    /// Reads everything but the frames.
    pub(crate) fn read(
        input: &mut Input<'_>,
        notes: &mut Notes,
    ) -> Result<(Self, Coverage), ErrorKind> {
        let mut reader = Reader::new();
        reader.set_len(input.len);
        let (mut file_type, mut movie) = (None, None);
        let (mut tracks, mut samples) = (Vec::new(), Vec::new());
        let mut outside = BTreeMap::new();
        let mut media = Some(Vec::new());
        let mut other_metadata = false;
        let coverage = loop {
            let event = match reader.read(input.at, &input.bytes) {
                Ok(Step::Need(range)) => {
                    input.fetch(range)?;
                    continue;
                }
                Ok(Step::Event(event)) => event,
                Ok(Step::Done) => break Coverage::Whole,
                Err(Error {
                    kind: Wrong::NotMp4,
                    ..
                }) => return Err(ErrorKind::UnknownFormat),
                Err(fault) if tracks.is_empty() => {
                    let listed = movie.is_some();
                    return Err(ErrorKind::without_tracks(Some(fault.into()), listed, notes));
                }
                Err(fault) => break Coverage::Stopped(fault.into()),
            };
            match event {
                Event::FileType(found) => file_type = Some(found),
                Event::Movie(found) => movie = Some(found),
                Event::Track(track) => tracks.push(*track),
                Event::Samples(found) => {
                    other_metadata |= found
                        .other
                        .iter()
                        .any(|atom| Self::playback_metadata(atom.code));
                    samples.push(*found);
                }
                Event::Atom(atom) => {
                    if atom.parent.is_none()
                        && atom.code == Code::MDAT
                        && !atom.body.is_empty()
                        && let Some(ranges) = &mut media
                    {
                        if ranges.len() == Self::MAX_MEDIA_RANGES {
                            media = None;
                        } else {
                            ranges.push(atom.body.clone());
                        }
                    }
                    let mut movie = movie.iter().map(|movie: &Movie| movie.atom.range());
                    let is_inside = movie.any(|moov| moov.contains(&atom.at));
                    if !is_inside && Self::playback_metadata(atom.code) {
                        other_metadata = true;
                    }
                    if let Some(name) = notes.atom(&atom).filter(|_| !is_inside) {
                        *outside.entry(name).or_insert(0) += 1;
                    }
                }
                Event::Damaged(fault) => notes.damaged(fault.into()),
                Event::Trailing(at) => notes.push(Note::Trailing { at }),
                _ => {}
            }
        };
        if tracks.is_empty() {
            return Err(ErrorKind::without_tracks(None, true, notes));
        }
        let no_movie = || {
            Fault::from(Error {
                at: 0,
                kind: Wrong::Missing(Code::MOOV),
            })
        };
        let stored = Self {
            file_type,
            movie: movie.ok_or_else(no_movie)?,
            tracks,
            samples,
            outside,
            media,
            other_metadata,
        };
        // Reading stops where an atom is cut off, but not if the file ends between a list of samples and those.
        let ends = stored.samples.iter().filter_map(Samples::data_end);
        let missing = ends.max().unwrap_or(0).saturating_sub(input.len);
        if coverage == Coverage::Whole && missing > 0 {
            notes.push(Note::CutShort { missing });
        }
        Ok((stored, coverage))
    }

    pub(crate) fn format(&self) -> Format {
        let fragmented = self.movie.fragmented;
        match &self.file_type {
            Some(file_type) if file_type.major != Code::QT => Format::Mp4 { fragmented },
            _ => Format::QuickTime { fragmented },
        }
    }

    /// The [`samples`](Self::samples) of each track.
    pub(crate) fn samples_by_track(&self) -> Vec<Vec<&Samples>> {
        let mut tracks = vec![Vec::new(); self.tracks.len()];
        for samples in &self.samples {
            tracks[samples.track as usize].push(samples);
        }
        tracks
    }

    pub(crate) fn describe(&self) -> Vec<Track> {
        let tracks = self.tracks.iter().zip(self.samples_by_track());
        let tracks = tracks.map(|(track, samples)| Tally::of(&samples).describe(track));
        tracks.collect()
    }

    /// How long a file with these tracks plays, from the start of the first to the end of the last.
    pub(crate) fn length(tracks: &[Track]) -> Option<Length> {
        let placed = tracks.iter().filter_map(|track| {
            let (start, length) = (track.start?.nanoseconds(), track.length?);
            let ticks = length.span().to_duration().as_nanos().cast_signed();
            Some((start, start + ticks, length))
        });
        let placed: Vec<_> = placed.collect();
        let Some(start) = placed.iter().map(|&(start, ..)| start).min() else {
            let lengths = tracks.iter().filter_map(|track| track.length);
            return lengths.max_by_key(|length| length.span().to_duration());
        };
        let (from, end, length) = placed
            .into_iter()
            .max_by_key(|&(from, end, _)| (end, -from))?;
        if from == start {
            return Some(length);
        }
        let ticks = u64::try_from(end - start).ok()?;
        Some(length.with_span(Span::new(ticks, Clock::NANOSECONDS)))
    }
}

/// What an edit shows for a while.
#[derive(Clone, Copy)]
enum Part {
    Nothing(Span),

    /// Something of the track. `None` if nobody can say for how long.
    Shown(Option<Span>),
}

impl Part {
    /// How long all of `parts` last, or none of `clock` if there are none. `None` if that is not known
    /// of one.
    fn total(parts: &[Self], clock: Clock) -> Option<Span> {
        let mut lengths = parts.iter().map(|part| match *part {
            Self::Nothing(length) => Some(length),
            Self::Shown(length) => length,
        });
        let first = lengths.next().unwrap_or(Some(Span::new(0, clock)))?;
        lengths.try_fold(first, |sum, length| Self::combine(Span::plus, sum, length?))
    }

    fn is_longer(ours: Span, theirs: Span) -> bool {
        let scaled =
            |span: Span, by: Span| u128::from(span.ticks) * u128::from(by.clock.ticks_per_second());
        scaled(ours, theirs) > scaled(theirs, ours)
    }

    /// Adds or subtracts, in nanoseconds if no clock counts both exactly. `None` if that does not fit.
    fn combine(exact: fn(Span, Span) -> Option<Span>, ours: Span, theirs: Span) -> Option<Span> {
        let rounded = |span: Span| {
            let ticks = u64::try_from(span.to_duration().as_nanos()).ok()?;
            Some(Span::new(ticks, Clock::NANOSECONDS))
        };
        exact(ours, theirs).or_else(|| exact(rounded(ours)?, rounded(theirs)?))
    }
}

/// What a track's samples add up to.
#[derive(Clone, Default)]
pub(crate) struct Tally {
    /// Presentation times at which the first of them starts and the last ends.
    pub(crate) played: Option<(i64, i64)>,

    samples: u64,

    /// Duration of the first.
    first: u32,

    /// Duration of the last.
    last: u32,

    /// Whether any but the last lasts longer or shorter than the first.
    varies: bool,

    /// Duration of all of them.
    total: u64,
}

impl Tally {
    /// Of all `samples`, which belong to one track.
    pub(crate) fn of(samples: &[&Samples]) -> Self {
        let mut tally = Self::default();
        let stretches = samples.iter().flat_map(|samples| samples.stretches());
        stretches.for_each(|stretch| tally.add(&stretch));
        tally
    }

    fn add(&mut self, stretch: &Stretch) {
        let duration = stretch.duration;
        if self.samples == 0 {
            self.first = duration;
        } else {
            self.varies |= self.last != self.first;
        }
        self.varies |= stretch.samples > 1 && duration != self.first;
        self.last = duration;
        self.samples += stretch.samples;
        let ticks = stretch.samples.saturating_mul(duration.into());
        self.total = self.total.saturating_add(ticks);
        // Samples whose presentation time is damaged still decode at some time.
        let start = stretch
            .dts
            .saturating_add(stretch.shift.unwrap_or(0).into());
        let end = start.saturating_add_unsigned(ticks);
        let (first, last) = self.played.unwrap_or((start, end));
        self.played = Some((first.min(start), last.max(end)));
    }

    fn describe(&self, track: &Mp4Track) -> Track {
        let kind = Kind::of_handler(track.handler);
        let language = track.language.as_str().filter(|&code| code != "und");
        let (start, length) = if track.timing.edits.is_empty() {
            self.unedited(track)
        } else {
            self.edited(track)
        };
        Track {
            index: track.index,
            kind,
            setups: track.entries.iter().map(Setup::of_entry).collect(),
            language: language.map(Into::into),
            name: None,
            start,
            length,
            frame_rate: self.frame_rate(track).filter(|_| kind == Kind::Video),
        }
    }

    /// When a track without edits starts to play, and for how long.
    fn unedited(&self, track: &Mp4Track) -> (Option<Moment>, Option<Length>) {
        let clock = track.timing.clock;
        if let Some((start, end)) = self.played {
            let length = Span::new(end.abs_diff(start), clock);
            (
                Some(Moment::new(start, clock)),
                Some(Length::Counted(length)),
            )
        } else {
            let declared = track.duration.map(|ticks| Span::new(ticks, clock));
            (None, declared.map(Length::Declared))
        }
    }

    /// The same for one with edits.
    fn edited(&self, track: &Mp4Track) -> (Option<Moment>, Option<Length>) {
        let clock = track.timing.clock;
        let edits = track.timing.edits.iter();
        let parts: Vec<_> = edits.flat_map(|edit| self.parts(edit, clock)).collect();
        let is_nothing = |part: &&Part| matches!(part, Part::Nothing(_));
        let (before, playing) = parts.split_at(parts.iter().take_while(is_nothing).count());

        let start = Part::total(before, clock).filter(|_| !playing.is_empty());
        let start = start.filter(|_| self.played.is_some()).and_then(|start| {
            let ticks = i64::try_from(start.ticks).ok()?;
            Some(Moment::new(ticks, start.clock))
        });
        let is_open = |edit: &Edit| matches!(edit, Edit::Play { length: None, .. });
        let known = if track.timing.edits.iter().any(is_open) {
            Length::Counted
        } else {
            Length::Declared
        };
        (start, Part::total(playing, clock).map(known))
    }

    /// What `edit` comes to. If it plays from before the first sample, nothing is shown until that one.
    fn parts(&self, edit: &Edit, clock: Clock) -> impl Iterator<Item = Part> {
        let (wait, shown) = match *edit {
            Edit::Empty(length) => (Some(length), None),
            Edit::Hold { length, .. } => (None, Some(Part::Shown(Some(length)))),
            Edit::Scaled { length, .. } => (None, Some(Part::Shown(length))),
            Edit::Play { start, length } => {
                let wait = self.played.map_or(0, |(first, _)| {
                    first.saturating_sub(start).max(0).unsigned_abs()
                });
                let wait = Span::new(wait, clock);
                let to_end = self.played.map(|(first, last)| {
                    let ticks = last.saturating_sub(first.max(start)).max(0);
                    Span::new(ticks.unsigned_abs(), clock)
                });
                match length {
                    None => (Some(wait), Some(Part::Shown(to_end))),
                    Some(length) if wait.ticks == 0 => (None, Some(Part::Shown(Some(length)))),
                    Some(length) if Part::is_longer(length, wait) => {
                        let left = Part::combine(Span::minus, length, wait);
                        (Some(wait), Some(Part::Shown(left)))
                    }
                    // It ends before there is anything to show.
                    Some(length) => (Some(length), None),
                }
            }
        };
        let wait = wait.filter(|wait| wait.ticks > 0).map(Part::Nothing);
        wait.into_iter().chain(shown)
    }

    /// How fast the track's frames follow each other. One frame has no rate.
    fn frame_rate(&self, track: &Mp4Track) -> Option<FrameRate> {
        let clock = track.timing.clock;
        if self.samples < 2 || self.total == 0 {
            None
        } else if self.varies {
            Some(FrameRate::Varying {
                frames: self.samples,
                over: Span::new(self.total, clock),
            })
        } else {
            Some(FrameRate::Constant(Span::new(self.first.into(), clock)))
        }
    }
}

impl Setup {
    fn of_entry(entry: &Entry) -> Self {
        let codec = Codec::of_entry(entry);
        Self {
            codec,
            stored_name: entry.codec.to_string(),
            codec_string: CodecString::of_entry(entry),
            packing: entry.packing.clone(),
            external: entry.external,
            picture: entry.video.map(|video| Picture {
                width: video.width.into(),
                height: video.height.into(),
                alpha_mode: None,
            }),
            sound: entry.audio.map(|audio| Sound {
                rate: Some(audio.rate).filter(|&rate| rate > 0.0),
                channels: audio.channels,
                bits: entry.value_bits().filter(|_| codec == Codec::Pcm),
            }),
        }
    }
}
