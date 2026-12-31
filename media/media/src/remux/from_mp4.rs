//! A new Matroska file made of an MP4 one.
//!
//! The source is looked at as the Matroska file that it would become: every frame has the time that it would be
//! stored with. From there on, a cut is the same as in a file that was one from the start.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::num::NonZeroU32;
use std::ops::Range;
use std::time::Duration;

use media_isobmff::{Code, Entry as Mp4Entry};
use media_matroska::{
    DocType, Entry, Id, Index, Kind as MatroskaKind, NewTrack, Preface, WriteError,
};
use media_opus::Packet as OpusPacket;
use media_types::{Clock, Discard, Packet, Packing};

use super::losses::Losses;
use super::{PROGRAM, Remuxed};
use crate::coding::Coding;
use crate::exact::Exact;
use crate::hevc::Headers;
use crate::input::Input;
use crate::language;
use crate::look::Look;
use crate::note::Note;
use crate::splice::Splice;
use crate::splice::lane::{Lane, Plain};
use crate::survey::{Lane as Shape, MOST, Shown, Span, Survey, Take};
use crate::{Caveat, ErrorKind, Kind, Mp4, Refusal, Source};

/// Nanoseconds in a tick of a new file.
const TICK: i64 = 1_000_000;

/// An MP4 file as the source of a Matroska one.
pub(crate) struct FromMp4<'a> {
    pub(crate) source: &'a Source,
    pub(crate) stored: &'a Mp4,

    /// The bytes of `moov`.
    pub(crate) moov: &'a [u8],

    /// Which of the two kinds to make.
    pub(crate) to: DocType,
}

/// A track that is to be in the new file.
struct Strip<'a> {
    lane: Lane<'a>,
    entry: &'a Mp4Entry,
    coding: Coding,
    plays: Plain,

    /// How much later than it is heard a sound is stored. Players drop this much at the start, and take it off
    /// every time.
    delay: Exact,

    /// How long each frame lasts, in nanoseconds, if that is the same for all.
    frame: Option<u64>,

    /// How many of the first frames of a sound are left out, as nothing that plays needs them.
    skipped: usize,

    /// How much at the end of the last frame is not to be heard, in nanoseconds.
    extra: u64,

    /// A tick of the clock that the length of an edit is counted in.
    edit_tick: Exact,
}

/// The frames of a track that go into the new file, one after another.
struct Frames<'a> {
    strip: &'a Strip<'a>,
    survey: &'a Survey,
    take: &'a Take,
    packets: Box<dyn Iterator<Item = (usize, Packet)> + 'a>,

    /// How many of those there are.
    count: usize,

    /// When the first is stored to be on, less when it is decoded.
    lead: Exact,

    /// When the last that is taken ends.
    end: i64,

    next: Option<Next>,
}

/// A frame that is ready to be stored.
struct Next {
    /// Its place in the order of all tracks.
    order: i64,

    packet: Packet,

    /// When it is no longer seen or heard.
    ends: i64,
}

impl FromMp4<'_> {
    /// Bytes to read at once. Only the first few of a frame or two of each track matter.
    pub(crate) const CHUNK: u64 = 4 << 10;

    /// Works out a file with the tracks that have these indices. If a `range` is given, only what plays in
    /// that.
    pub(crate) fn run(
        &self,
        indices: &[u32],
        range: Option<(Duration, Option<Duration>)>,
        file: &mut Input<'_>,
    ) -> Result<Remuxed, ErrorKind> {
        let mut sampled = Vec::new();
        let mut splice = Splice::of_mp4(self.stored, self.source.tracks(), self.source.size());
        // Even a whole track can end in decode-only pictures. The last
        // visible one has to hold until the end of that interval.
        splice.inspect_hevc(self.stored, indices, file, &mut sampled)?;
        let mut count = 0_usize;
        let mut left_out = Vec::new();
        let mut strips = Vec::new();
        for &index in indices {
            let lane = splice.lane(index as usize);
            if !matches!(lane.described.kind, Kind::Video | Kind::Audio) {
                left_out.push(Caveat::Unsupported {
                    track: index,
                    codec: self.name(&lane),
                });
                continue;
            }
            count = count.saturating_add(lane.available);
            if count > MOST {
                return Err(ErrorKind::refused(None, WriteError::TooMany(Id::BLOCK)));
            }
            let strip = Strip::new(lane, self, file).map_err(|kind| kind.of_track(index))?;
            strips.push((index, strip));
        }
        if strips.is_empty() {
            let name = left_out.first().and_then(|caveat| match caveat {
                Caveat::Unsupported { track, codec } => Some((*track, codec.clone())),
                _ => None,
            });
            return Err(name.map_or(ErrorKind::NoFrames, |(track, codec)| {
                ErrorKind::refused(Some(track), Refusal::Codec(codec))
            }));
        }

        let exact = |time| Exact::of_duration(time).ok_or(ErrorKind::TimeRange);
        let asked = range.map(|(from, to)| splice.cut(exact(from)?, to.map(exact).transpose()?));
        let asked = asked.transpose()?;
        let zero = Self::tick(splice.start.ok_or(ErrorKind::TimeRange)?)?;
        let span = Span {
            zero,
            from: asked.map_or(Ok(zero), |cut| Self::tick(cut.from))?,
            to: asked.and_then(|cut| cut.to).map(Self::tick).transpose()?,
        };
        let kept: Vec<_> = strips.iter().map(|&(index, _)| index).collect();
        let survey = self.survey(&strips)?;
        let cut = survey.take(span, &kept)?;

        let mut caveats = Vec::new();
        if self.source.is_damaged() {
            caveats.push(Caveat::Damaged);
        }
        let until = asked.and_then(|cut| cut.to);
        let is_short = |strip: &Strip<'_>| strip.is_short(until);
        // One without a strip has nothing that is there, or nothing that plays.
        let short = strips.iter().filter(|(index, strip)| {
            strip
                .as_ref()
                .map_or_else(|| splice.lane(*index as usize).is_short(i64::MAX), is_short)
        });
        caveats.extend(short.map(|&(track, _)| Caveat::CutShort { track }));
        caveats.extend(cut.caveats.iter().cloned());
        caveats.extend(left_out);

        let taken = strips.iter().filter_map(|(index, strip)| {
            let take = cut.takes[*index as usize].as_ref()?;
            Some((*index, strip.as_ref()?, take))
        });
        let taken: Vec<_> = taken.collect();
        let origin = if range.is_some() {
            cut.from
        } else {
            // What starts late in the source does so in the new file too.
            cut.from.min(0)
        };
        let disabled = taken.iter().filter(|(_, strip, _)| !strip.lane.enabled);
        caveats.extend(disabled.map(|&(track, ..)| Caveat::Disabled { track }));
        let mut losses = Losses::new(self.stored, self.moov);
        let mut sounds = taken.iter().filter(|(_, strip, _)| strip.is_sound());
        let is_trimmed = |strip: &Strip<'_>| strip.delay > Exact::ZERO || strip.extra > 0;
        let is_gapless =
            sounds.clone().next().is_some() && sounds.all(|(_, strip, _)| is_trimmed(strip));
        losses.movie(self.stored, is_gapless);
        let entries = taken
            .iter()
            .map(|(index, strip, take)| {
                strip.check_start(file, &survey, take)?;
                let entry = strip.describe(self.stored, &mut losses)?;
                Entry::new(&entry).map_err(|reason| ErrorKind::refused(Some(*index), reason))
            })
            .collect::<Result<Vec<_>, ErrorKind>>()?;
        caveats.extend(losses.notes.finish().into_iter().filter_map(Note::lost));

        let refused = |reason| ErrorKind::refused(None, reason);
        let index = Index::new(Preface::new(self.to, PROGRAM), entries).map_err(refused)?;
        let output = Self::fill(index, &survey, &taken, origin)?;
        Ok(Remuxed {
            output: output.finish().into(),
            tracks: taken.iter().map(|&(track, ..)| track).collect(),
            range: range.map(|_| cut.range.clone()),
            to_end: cut.to.is_none(),
            hidden: Vec::new(),
            caveats,
        })
    }

    /// Place each source track on the same timeline as a Matroska cut.
    fn survey(&self, strips: &[(u32, Option<Strip<'_>>)]) -> Result<Survey, ErrorKind> {
        let mut shapes: Vec<_> = self.stored.tracks.iter().map(|_| Shape::empty()).collect();
        for (index, strip) in strips {
            if let Some(strip) = strip {
                shapes[*index as usize] = strip.shape()?;
            }
        }
        Ok(Survey::of(shapes, TICK))
    }

    /// Puts the frames into the new file, which starts at `origin`.
    fn fill(
        mut index: Index,
        survey: &Survey,
        taken: &[(u32, &Strip<'_>, &Take)],
        origin: i64,
    ) -> Result<Index, ErrorKind> {
        let mut frames = Vec::with_capacity(taken.len());
        for &(_, strip, take) in taken {
            frames.push(Frames::new(strip, survey, take)?);
        }
        let mut order = BinaryHeap::new();
        for (place, frames) in frames.iter().enumerate() {
            order.extend(
                frames
                    .next
                    .as_ref()
                    .map(|next| Reverse((next.order, place))),
            );
        }
        let mut length = 0;
        while let Some(Reverse((_, place))) = order.pop() {
            let frames = &mut frames[place];
            let Some(Next {
                mut packet, ends, ..
            }) = frames.next.take()
            else {
                continue;
            };
            frames.advance()?;
            let track = packet.track;
            packet.track = u32::try_from(place).map_err(|_| ErrorKind::TimeRange)?;
            packet.pts = packet.pts.and_then(|pts| pts.checked_sub(origin));
            let refused = |reason| ErrorKind::refused(Some(track), reason);
            index.add_packet(&packet).map_err(refused)?;
            length = length.max(ends.saturating_sub(origin));
            order.extend(
                frames
                    .next
                    .as_ref()
                    .map(|next| Reverse((next.order, place))),
            );
        }
        index.lasts(length.unsigned_abs());
        Ok(index)
    }

    /// What to call the codec of a track that can't be moved.
    fn name(&self, lane: &Lane<'_>) -> String {
        let track = &self.stored.tracks[lane.described.index as usize];
        let entry = track.entries.first();
        entry.map_or_else(|| track.handler.to_string(), Coding::name)
    }

    /// Rounds to a whole tick, in nanoseconds.
    fn tick(time: Exact) -> Result<i64, ErrorKind> {
        let ticks = time.ticks_of(Clock::per_second(1000));
        let time = ticks.and_then(|ticks| ticks.checked_mul(TICK));
        time.ok_or(ErrorKind::TimeRange)
    }
}

impl<'a> Strip<'a> {
    /// `None` if nothing of the track plays.
    fn new(
        lane: Lane<'a>,
        source: &FromMp4<'a>,
        file: &mut Input<'_>,
    ) -> Result<Option<Self>, ErrorKind> {
        let refused = |reason: Refusal| ErrorKind::refused(None, reason);
        // Nothing is known to be in a file that is not this one.
        let track = &source.stored.tracks[lane.described.index as usize];
        if track.entries.iter().any(|entry| entry.external) {
            return Err(refused(Refusal::External));
        }
        let Some(first) = lane.packets().next() else {
            return Ok(None);
        };
        if lane.packets().any(|packet| packet.setup != first.setup) {
            return Err(refused(WriteError::Setups.into()));
        }
        let entry = track.entries.get(first.setup as usize);
        let entry = entry.ok_or_else(|| refused(Refusal::Setup("it".into())))?;
        if entry.packing != Packing::Whole {
            return Err(refused(Refusal::Encrypted));
        }
        let Some(plays) = lane.plain()? else {
            return Ok(None);
        };
        let bytes = Self::start_of(&first, file)?;
        let coding = Coding::of_entry(entry, &bytes, lane.clock()).map_err(refused)?;
        if source.to == DocType::WebM && !coding.is_in_webm() {
            return Err(refused(Refusal::NotInWebM(Coding::name(entry))));
        }
        let mut strip = Self {
            entry,
            coding,
            plays,
            delay: Exact::ZERO,
            frame: Self::frame(&lane),
            skipped: 0,
            extra: 0,
            edit_tick: Exact::new(1, source.stored.movie.clock).ok_or(ErrorKind::TimeRange)?,
            lane,
        };
        if strip.is_sound() {
            strip.set_delay()?;
            strip.set_extra(file)?;
        }
        Ok(Some(strip))
    }

    /// A sample description without arrays needs evidence in the sample
    /// that will actually start the new track.
    fn check_start(
        &self,
        file: &mut Input<'_>,
        survey: &Survey,
        take: &Take,
    ) -> Result<(), ErrorKind> {
        let track = self.lane.described.index;
        if self.coding.atom == Some(Code::HVCC)
            && let Some(setup) = self.coding.setup.as_deref()
            && setup.get(22) == Some(&0)
        {
            let mut packets = self.packets().enumerate();
            let first = packets.find_map(|(at, packet)| {
                take.times(at, survey.shown(track, at)?)?;
                Some(packet)
            });
            let first = first.ok_or(ErrorKind::NoFrames)?;
            if !Headers::starts_in_band(file, setup, &first)? {
                return Err(ErrorKind::refused(
                    Some(track),
                    Refusal::Setup(Coding::name(self.entry)),
                ));
            }
        }
        Ok(())
    }

    /// The first few bytes of a frame.
    fn start_of(packet: &Packet, file: &mut Input<'_>) -> Result<Vec<u8>, ErrorKind> {
        const ENOUGH: u64 = 4;
        let range = packet.payload.ranges().next().unwrap_or_default();
        let end = range.end.min(range.start.saturating_add(ENOUGH));
        Ok(file.get(range.start..end)?.to_vec())
    }

    fn is_sound(&self) -> bool {
        self.lane.described.kind == Kind::Audio
    }

    /// How far apart the frames start, in ticks.
    fn lengths(lane: &Lane<'_>) -> impl Iterator<Item = u64> + use<> {
        let mut times: Vec<_> = lane.times().map(|(_, pts, _)| pts).collect();
        times.sort_unstable();
        let lengths = times.windows(2).map(|two| two[1].abs_diff(two[0]));
        lengths.collect::<Vec<_>>().into_iter()
    }

    /// How long each frame lasts, if they follow one another evenly.
    fn frame(lane: &Lane<'_>) -> Option<u64> {
        let mut lengths = Self::lengths(lane);
        let length = lengths.next().filter(|&length| length > 0)?;
        let is_same = lengths.all(|other| other == length);
        let length = Exact::new(length, lane.clock()).filter(|_| is_same)?;
        u64::try_from(length.ticks_of(Clock::NANOSECONDS)?).ok()
    }

    /// Works out how much sound a decoder makes before the first that is to be heard.
    fn set_delay(&mut self) -> Result<(), ErrorKind> {
        let clock = self.lane.clock();
        let heard = self.plays.from.minus(self.plays.shift);
        let heard = heard.ok_or(ErrorKind::TimeRange)?;
        // More than the decoder needs is sound that was cut off, and is left out.
        let on = heard
            .ticks_of(clock)
            .and_then(|heard| self.lane.on_at(heard));
        self.skipped = on.map_or(0, |(place, _)| self.lane.settled(place));
        let first = self.packets().next().and_then(|packet| packet.pts);
        let first = Exact::new(first.ok_or_else(Self::untimed)?, clock);
        let before = first.and_then(|first| heard.minus(first));
        self.delay = before.ok_or(ErrorKind::TimeRange)?.max(Exact::ZERO);
        // An Opus file says so twice, and both have to be the same. Without an edit, it is the header that is
        // right.
        if self.coding.id == Coding::OPUS {
            let rate = Clock::per_second(Coding::OPUS_RATE);
            let skip = self.delay.ticks_of(rate);
            let skip = skip.and_then(|skip| u16::try_from(skip).ok());
            let skip = skip.ok_or(ErrorKind::TimeRange)?.max(self.coding.skip);
            self.coding.set_skip(skip);
            self.delay = Exact::new(skip, rate).ok_or(ErrorKind::TimeRange)?;
        }
        Ok(())
    }

    /// Works out how much of the last frame is not to be heard: what the source plays no more, and what the
    /// frame has beyond the time that the source gives it.
    fn set_extra(&mut self, file: &mut Input<'_>) -> Result<(), ErrorKind> {
        let Some(last) = self.packets().last() else {
            return Ok(());
        };
        let clock = self.lane.clock();
        let too_large = || ErrorKind::TimeRange;
        let start = Exact::new(last.pts.ok_or_else(Self::untimed)?, clock).ok_or_else(too_large)?;
        let said = Exact::new(last.duration.unwrap_or(0), clock).ok_or_else(too_large)?;
        let whole = if self.coding.id == Coding::OPUS {
            let bytes = Self::start_of(&last, file)?;
            let samples = OpusPacket::samples_of(&bytes).ok();
            samples.and_then(|samples| Exact::new(samples, Clock::per_second(Coding::OPUS_RATE)))
        } else {
            self.whole_frame()
        };
        let whole = whole.unwrap_or(said).max(said);
        let end = start.plus(whole).ok_or_else(too_large)?;
        let heard = self.end()?.minus(self.plays.shift).ok_or_else(too_large)?;
        let extra = end
            .minus(heard)
            .and_then(|extra| extra.ticks_of(Clock::NANOSECONDS));
        self.extra = extra
            .and_then(|extra| u64::try_from(extra).ok())
            .unwrap_or(0);
        Ok(())
    }

    /// How long a frame of this codec lasts, if all but the last are said to last as long. Files that were made
    /// of others may have times that are rounded to milliseconds.
    fn whole_frame(&self) -> Option<Exact> {
        let rate = self.coding.audio?.rate;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "rates are whole numbers of 32 bits"
        )]
        let rate = NonZeroU32::new(rate as u32)?.into();
        let frame = Exact::new(self.coding.frame?, rate)?;
        let nanoseconds = u64::try_from(frame.ticks_of(Clock::NANOSECONDS)?).ok()?;
        let mut lengths = Self::lengths(&self.lane).peekable();
        lengths.peek()?;
        let is_whole = lengths.all(|length| {
            let length = Exact::new(length, self.lane.clock());
            let length = length.and_then(|length| length.ticks_of(Clock::NANOSECONDS));
            let length = length.and_then(|length| u64::try_from(length).ok());
            length.is_some_and(|length| length.abs_diff(nanoseconds) <= TICK.unsigned_abs())
        });
        is_whole.then_some(frame)
    }

    fn untimed() -> ErrorKind {
        ErrorKind::refused(None, WriteError::Untimed)
    }

    /// Those of its packets that are there, without sound that is before or after everything that plays.
    fn packets(&self) -> impl Iterator<Item = Packet> + use<'a> {
        let clock = self.lane.clock();
        let ends = self.plays.to.minus(self.plays.shift);
        let ends = ends.filter(|_| self.is_sound());
        let packets = self
            .lane
            .all
            .as_stored()
            .take(self.lane.available)
            .skip(self.skipped);
        packets.take_while(move |packet| {
            let start = packet.pts.and_then(|pts| Exact::new(pts, clock));
            // One without a time is found to be damaged later.
            let is_past = start.zip(ends).is_some_and(|(start, ends)| start >= ends);
            !is_past
        })
    }

    /// When the last that plays ends, on the source's timeline. Edits are often counted on a slower clock than
    /// sound, so a small part of a frame after that is no sign that it is not to be heard. A picture stays for
    /// as long as an edit goes on, unless others are missing after it.
    fn end(&self) -> Result<Exact, ErrorKind> {
        let packets = Lane::end_of(self.packets());
        let end = Exact::new(packets, self.lane.clock());
        let end = end.and_then(|end| end.plus(self.plays.shift));
        let end = end.ok_or(ErrorKind::TimeRange)?;
        let over = end.minus(self.plays.to).ok_or(ErrorKind::TimeRange)?;
        let stays = !self.is_sound() && over < Exact::ZERO && !self.is_short(None);
        Ok(if over > self.edit_tick || stays {
            self.plays.to
        } else {
            end
        })
    }

    /// Whether frames are missing that would be on before this time.
    fn is_short(&self, until: Option<Exact>) -> bool {
        let to = until.map_or(self.plays.to, |until| until.min(self.plays.to));
        let to = to.minus(self.plays.shift);
        let to = to.and_then(|to| to.ticks_of(self.lane.clock()));
        self.lane.is_short(to.unwrap_or(i64::MAX))
    }

    /// When a time of the track is stored.
    fn stored(&self, pts: i64) -> Result<Exact, ErrorKind> {
        let time = Exact::new(pts, self.lane.clock());
        let time = time.and_then(|time| time.plus(self.plays.shift)?.plus(self.delay));
        time.ok_or(ErrorKind::TimeRange)
    }

    /// When each of its packets is on in the new file, if that had all of them.
    fn shape(&self) -> Result<Shape, ErrorKind> {
        let tick = FromMp4::tick;
        let mut blocks = Vec::new();
        for (at, packet) in self.packets().enumerate() {
            let start = packet.pts.ok_or_else(Self::untimed)?;
            let end = start.checked_add_unsigned(packet.duration.unwrap_or(0));
            let end = self.stored(end.ok_or(ErrorKind::TimeRange)?)?;
            blocks.push(Shown::new(
                tick(self.stored(start)?)?..tick(end)?,
                packet.key
                    && self
                        .lane
                        .all
                        .hevc()
                        .get(at + self.skipped)
                        .is_none_or(|facts| !facts.needs_earlier),
                self.lane.all.is_visible(at + self.skipped),
            ));
        }
        let from = tick(self.plays.from)?;
        let end = tick(self.end()?)?;
        let delay = tick(self.delay)?;
        let window = if self.is_sound() {
            if let Some(last) = blocks.last_mut() {
                last.to = end.saturating_add(delay).max(last.from);
            }
            from..end
        } else {
            Shown::last_until_next(&mut blocks);
            if let Some(last) = blocks
                .iter_mut()
                .filter(|shown| !shown.suppressed)
                .max_by_key(|shown| shown.from)
            {
                last.to = last.to.max(end);
            }
            let is_all = blocks.iter().all(|shown| shown.to <= end);
            from..if is_all { i64::MAX } else { end }
        };
        let kind = self.lane.described.kind;
        Ok(Shape::new(kind, blocks, delay, TICK, window))
    }

    /// Says what the new file has of the track besides its frames, and notes what it does not.
    fn describe(&self, stored: &Mp4, losses: &mut Losses<'_>) -> Result<NewTrack, ErrorKind> {
        let track = &stored.tracks[self.lane.described.index as usize];
        let refused = |reason| ErrorKind::refused(Some(track.index), reason);
        let kind = if self.is_sound() {
            MatroskaKind::Audio
        } else {
            MatroskaKind::Video
        };
        let mut new = NewTrack::new(u64::from(track.index) + 1, kind, self.coding.id);
        new.setup.clone_from(&self.coding.setup);
        new.default = track.enabled;
        new.name = Self::name_of(&track.handler_name).map(Into::into);
        new.frame = self.frame;
        new.audio = self.coding.audio;
        let mut used = Vec::new();
        if !self.is_sound() {
            let look = Look::of(self.entry, track, &stored.movie).map_err(refused)?;
            new.video = Some(look.video);
            used = look.used;
            if look.is_scaled {
                losses.notes.not_read("scale".into(), track.atom.at);
            }
        }
        let delay = self.delay.ticks_of(Clock::NANOSECONDS);
        new.delay = delay
            .and_then(|delay| u64::try_from(delay).ok())
            .unwrap_or(0);
        if self.coding.id == Coding::OPUS {
            new.preroll = Coding::OPUS_PREROLL;
        }
        if let Some(language) = language::to_matroska(&track.language) {
            new.language = language;
        } else {
            losses.notes.not_read("language".into(), track.atom.at);
        }

        let kind = self.lane.described.kind;
        let mut coded = self.entry.atoms.iter();
        let coded = coded.position(|atom| Some(atom.code) == self.coding.atom);
        for (at, atom) in self.entry.atoms.iter().enumerate() {
            // QuickTime wraps what the decoder needs in an atom with some more that say what it is for.
            let is_wrapping = self.coding.atom == Some(Code(*b"esds"))
                && matches!(&atom.code.0, b"wave" | b"frma" | b"mp4a" | b"\0\0\0\0");
            if Some(at) != coded && !is_wrapping && !used.contains(&atom.at) {
                losses.atom(atom, kind);
            }
        }
        let fragments = self.lane.all.other();
        for atom in track.other.iter().chain(fragments) {
            losses.atom(atom, kind);
        }
        Ok(new)
    }

    /// What a person called the track. Programs put their own names there if nobody did.
    fn name_of(handler: &str) -> Option<&str> {
        let is_generic = handler.to_ascii_lowercase().contains("handler")
            || handler.starts_with("Core Media")
            || handler.starts_with("ISO Media file produced by");
        (!handler.is_empty() && !is_generic).then_some(handler)
    }
}

impl<'a> Frames<'a> {
    fn new(strip: &'a Strip<'a>, survey: &'a Survey, take: &'a Take) -> Result<Self, ErrorKind> {
        let track = strip.lane.described.index;
        let on = |(at, _): &(usize, Packet)| take.times(*at, survey.shown(track, *at)?);
        let ends = strip
            .packets()
            .enumerate()
            .filter(|(at, _)| !take.hidden(*at));
        let ends = ends.filter_map(|packet| Some(on(&packet)?.end));
        let end = ends.max().unwrap_or(0);
        let first = strip.packets().next();
        let decoded = first
            .as_ref()
            .and_then(|first| Some((first.pts?, first.dts?)));
        let (pts, dts) = decoded.ok_or_else(Strip::untimed)?;
        let lead = Exact::new(dts, strip.lane.clock());
        let lead = lead.and_then(|dts| strip.stored(pts).ok()?.minus(dts));
        let mut frames = Self {
            strip,
            survey,
            take,
            packets: Box::new(strip.packets().enumerate()),
            count: strip.packets().count(),
            lead: lead.ok_or(ErrorKind::TimeRange)?,
            end,
            next: None,
        };
        frames.advance()?;
        Ok(frames)
    }

    /// Finds the next that is taken.
    fn advance(&mut self) -> Result<(), ErrorKind> {
        let track = self.strip.lane.described.index;
        let taken = self.packets.by_ref().find_map(|(at, packet)| {
            let times = self.take.times(at, self.survey.shown(track, at)?)?;
            Some((at, packet, times))
        });
        self.next = taken
            .map(|(at, packet, times)| self.ready(at, &packet, &times))
            .transpose()?;
        Ok(())
    }

    /// The same frame as it is stored, given its place in the track and when it is on.
    fn ready(&self, at: usize, packet: &Packet, times: &Range<i64>) -> Result<Next, ErrorKind> {
        let strip = self.strip;
        let mut new = Packet::new(packet.track, packet.payload.clone());
        new.pts = Some(times.start);
        new.key = packet.key;
        let is_final = strip.is_sound() && at + 1 == self.count;
        new.discard = Discard {
            start: 0,
            end: if is_final { strip.extra } else { 0 },
        };

        // Only what the start of the next frame does not tell is stored.
        let next = self.survey.shown(packet.track, at + 1);
        let has_gap = strip.is_sound() && next.is_some_and(|next| next.from > times.end);
        let length = times.end.abs_diff(times.start);
        let is_usual = |frame: u64| frame.abs_diff(length) < TICK.unsigned_abs();
        let is_said = strip.frame.is_some_and(is_usual) && new.discard.end == 0;
        let is_known = times.end < i64::MAX;
        if is_known && !is_said && (times.end == self.end || has_gap) {
            new.duration = Some(length);
        }

        let dts = packet.dts.ok_or_else(Strip::untimed)?;
        let order = Exact::new(dts, strip.lane.clock());
        let order = order.and_then(|dts| dts.plus(self.lead)?.ticks_of(Clock::NANOSECONDS));
        let ends = if self.take.hidden(at) {
            i64::MIN
        } else if is_known {
            times.end
        } else {
            times.start
        };
        let delay = FromMp4::tick(strip.delay)?;
        Ok(Next {
            order: order.ok_or(ErrorKind::TimeRange)?,
            packet: new,
            ends: ends.saturating_sub(delay),
        })
    }
}
