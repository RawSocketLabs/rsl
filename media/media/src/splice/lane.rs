//! One track of the source, and what plays of it when.

use std::collections::VecDeque;
use std::iter;
use std::ops::Range;
use std::slice;

use media_types::{Clock, Edit, Packet, Span, Track as Timing};

use super::packets::Packets;
use super::{Cut, Strand};
use crate::exact::Exact;
use crate::{Codec, ErrorKind, Kind, Refusal, Track};

/// A track of the source.
pub(crate) struct Lane<'a> {
    pub(crate) timing: &'a Timing,

    /// Whether it is meant to be played.
    pub(crate) enabled: bool,

    pub(crate) described: &'a Track,
    pub(crate) all: Packets<'a>,

    /// When its first packet is presented and its last one ends, before edits.
    pub(super) played: Option<(i64, i64)>,

    /// How long after the first of these it can play from.
    unheard: i64,

    /// How many of its packets are there, from the first on.
    pub(crate) available: usize,

    /// When the last of those ends.
    pub(crate) end: i64,

    /// When packets that are not there would be on: until the next that is, or forever.
    gaps: Vec<Range<i64>>,
}

/// An edit and when it is on, on the source's timeline.
#[derive(Debug)]
pub(crate) struct Placed {
    pub(crate) edit: Edit,
    pub(crate) from: Exact,
    pub(crate) to: Exact,
}

/// How a track plays that has a single part, at normal speed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Plain {
    /// From the time of a packet to when it is on, on the source's timeline.
    pub(crate) shift: Exact,

    /// When it starts to play, on the same.
    pub(crate) from: Exact,

    /// When it no longer does.
    pub(crate) to: Exact,

    /// Whether that is not said, but follows from its packets.
    pub(crate) is_open: bool,
}

impl Placed {
    /// The same with the time before the `first` packet as an edit of its own, if it plays from before that.
    /// Some players do not wait for the packet otherwise.
    fn split_wait(self, first: Exact, clock: Clock) -> Option<[Option<Self>; 2]> {
        let Edit::Play { start, length } = self.edit else {
            return Some([None, Some(self)]);
        };
        let wait = first.minus(Exact::new(start, clock)?)?;
        if wait <= Exact::ZERO || self.from >= self.to {
            return Some([None, Some(self)]);
        }
        let shows = self.from.plus(wait)?.min(self.to);
        let waiting = Self {
            edit: Edit::Empty(shows.minus(self.from)?.span()?),
            from: self.from,
            to: shows,
        };
        if shows == self.to {
            return Some([Some(waiting), None]);
        }
        let left = match length {
            Some(_) => Some(self.to.minus(shows)?.span()?),
            None => None,
        };
        let edit = Edit::Play {
            start: first.ticks_of(clock)?,
            length: left,
        };
        let playing = Self {
            edit,
            from: shows,
            ..self
        };
        Some([Some(waiting), Some(playing)])
    }
}

impl<'a> Lane<'a> {
    /// Missing packets to look at. Pictures are not stored further than this from where they are shown.
    const REORDERED: usize = 64;

    /// A track of a file of `size` bytes, of which at most `most` packets are looked at.
    pub(super) fn new(strand: &Strand<'a>, described: &'a Track, size: u64, most: usize) -> Self {
        let mut lane = Self {
            timing: strand.timing,
            enabled: strand.enabled,
            described,
            played: strand.packets.played(),
            unheard: strand.unheard,
            all: strand.packets.clone(),
            available: 0,
            end: 0,
            gaps: Vec::new(),
        };
        let external = described.setups.iter().any(|setup| setup.external);
        let is_there =
            |packet: &Packet| external || packet.payload.ranges().all(|range| range.end <= size);
        lane.available = lane.all.iter().take(most).take_while(is_there).count();
        lane.end = Self::end_of(lane.packets());
        let missing = lane.all.iter().skip(lane.available).take(Self::REORDERED);
        let missing = missing.map(|packet| packet.pts.unwrap_or(i64::MIN)..i64::MAX);
        lane.gaps = missing.collect();
        if !lane.gaps.is_empty() {
            for (_, pts, _) in lane.times() {
                let before = lane.gaps.iter_mut().filter(|gap| gap.start < pts);
                before.for_each(|gap| gap.end = gap.end.min(pts));
            }
        }
        lane
    }

    /// Takes the first packet whose time is damaged, and all after it, for missing.
    pub(crate) fn end_at_damage(&mut self) {
        let damaged = self.packets().position(|packet| packet.pts.is_none());
        if let Some(place) = damaged {
            self.available = place;
            self.end = Self::end_of(self.packets());
            self.gaps = iter::once(self.end..i64::MAX).collect();
        }
    }

    pub(crate) const fn clock(&self) -> Clock {
        self.timing.clock
    }

    /// When the last of `packets` ends.
    pub(crate) fn end_of(packets: impl Iterator<Item = Packet>) -> i64 {
        let ends = packets.filter_map(|packet| packet.pts?.checked_add_unsigned(packet.duration?));
        ends.max().unwrap_or(0)
    }

    /// Those that are there.
    pub(crate) fn packets(&self) -> impl Iterator<Item = Packet> + use<'a> {
        self.all.iter().take(self.available)
    }

    /// The places of those among them that only stand for others that are missing, from the first on.
    pub(crate) const fn missing(&self) -> &'a [usize] {
        self.all.missing()
    }

    /// Their places and presentation times. One whose time is damaged has none, and can't be copied.
    pub(crate) fn times(&self) -> impl Iterator<Item = (usize, i64, bool)> + use<'a> {
        let packets = self.packets().enumerate();
        packets.filter_map(|(place, packet)| Some((place, packet.pts?, packet.key)))
    }

    /// How long `edit` lasts. One without a length goes on until `end`.
    fn length_of(&self, edit: &Edit, end: i64) -> Option<Exact> {
        if let Some(length) = edit.length() {
            Exact::of_span(length)
        } else {
            self.presented(edit, end.saturating_sub(edit.start()?))
        }
    }

    /// How long `edit` takes to play this many ticks of the track.
    fn presented(&self, edit: &Edit, ticks: i64) -> Option<Exact> {
        let time = Exact::new(ticks.max(0), self.clock())?;
        match *edit {
            Edit::Scaled { rate, .. } if rate > 0 => time.at_speed(rate),
            _ => Some(time),
        }
    }

    /// When packets would be on that are not there, as far as that is known.
    pub(crate) fn missing_times(&self) -> impl Iterator<Item = i64> {
        self.gaps.iter().map(|gap| gap.start)
    }

    /// Its edits one after another. A track without any has one that shows all of it.
    pub(crate) fn placed(&self) -> Option<Vec<Placed>> {
        let (first, last) = self.played.unwrap_or_default();
        let clock = self.clock();
        let whole = Edit::Play {
            start: first.min(0),
            length: None,
        };
        let (edits, mut at) = match &self.timing.edits[..] {
            [] => (slice::from_ref(&whole), Exact::new(first.min(0), clock)?),
            edits => (edits, Exact::ZERO),
        };
        let first = Exact::new(first.checked_add(self.unheard)?, clock)?;
        let mut placed = Vec::new();
        for &edit in edits {
            let from = at;
            at = from.plus(self.length_of(&edit, last)?)?;
            let whole = Placed { edit, from, to: at };
            placed.extend(whole.split_wait(first, clock)?.into_iter().flatten());
        }
        Some(placed)
    }

    /// How it plays, if that is all in one part. `None` if nothing does.
    pub(crate) fn plain(&self) -> Result<Option<Plain>, ErrorKind> {
        let placed = self.placed().ok_or(ErrorKind::TimeRange)?;
        let has_packets = self.available > 0;
        let shows = |on: &&Placed| {
            // The last picture may be said to last no time.
            let is_all = on.edit.length().is_none();
            has_packets && !matches!(on.edit, Edit::Empty(_)) && (is_all || on.from < on.to)
        };
        let mut playing = placed.iter().filter(shows);
        let Some(on) = playing.next() else {
            return Ok(None);
        };
        let Edit::Play { start, .. } = on.edit else {
            return Err(ErrorKind::refused(
                Some(self.described.index),
                Refusal::Edits,
            ));
        };
        if playing.next().is_some() {
            return Err(ErrorKind::refused(
                Some(self.described.index),
                Refusal::Edits,
            ));
        }
        let shift = Exact::new(start, self.clock()).and_then(|start| on.from.minus(start));
        Ok(Some(Plain {
            shift: shift.ok_or(ErrorKind::TimeRange)?,
            from: on.from,
            to: on.to,
            is_open: on.edit.length().is_none(),
        }))
    }

    /// Whether packets are missing that would be on before this time of the track.
    pub(crate) fn is_short(&self, until: i64) -> bool {
        self.gaps.iter().any(|gap| gap.start < until)
    }

    /// Where a cut at about `time` is made.
    pub(super) fn point(&self, time: Exact) -> Option<Exact> {
        let clock = self.clock();
        let placed = self.placed()?;
        let on = placed.iter().find(|on| on.from <= time && time < on.to);
        let Some(&Placed {
            edit: Edit::Play { start, .. },
            from,
            to,
        }) = on
        else {
            return Exact::new(time.ticks_of(clock)?, clock);
        };
        // From here on, times are those of packets.
        let shift = Exact::new(start, clock)?.minus(from)?;
        let (time, end) = (time.plus(shift)?, to.plus(shift)?);
        let first = Exact::new(start, clock)?;
        let picture = if self.described.kind == Kind::Video {
            self.picture_near(time, first, end)
        } else {
            None
        };
        let nearest = Exact::new(time.ticks_of(clock)?, clock)?;
        picture.unwrap_or(nearest).minus(shift)
    }

    /// When the picture starts that `time` was meant to be, or the last one ends, if that is close enough.
    fn picture_near(&self, time: Exact, first: Exact, end: Exact) -> Option<Exact> {
        let clock = self.clock();
        let earliest = time.minus(Exact::of_duration(Exact::BEFORE)?)?.max(first);
        let latest = time.plus(Exact::of_duration(Exact::AFTER)?)?;
        // Most times are ruled out without the exact comparison.
        let near =
            earliest.ticks_of(clock)?.saturating_sub(1)..=latest.ticks_of(clock)?.saturating_add(1);
        let starts = self
            .times()
            .filter(|&(at, ..)| self.all.is_visible(at))
            .map(|(_, pts, _)| pts)
            .filter(|pts| near.contains(pts));
        let starts = starts.filter_map(|pts| Exact::new(pts, clock)).chain([end]);
        let close = starts.filter(|start| (earliest..latest).contains(start) && *start <= end);
        close.min_by_key(|start| start.distance(time))
    }

    /// The edits for what plays within `cut`. `None` if nothing does.
    pub(super) fn clip(&self, cut: Cut) -> Result<Option<Vec<Edit>>, ErrorKind> {
        let mut edits = Vec::new();
        for placed in self.placed().ok_or(ErrorKind::TimeRange)? {
            let from = placed.from.max(cut.from);
            let to = cut.to.map_or(placed.to, |to| placed.to.min(to));
            if from >= to {
                continue;
            }
            if edits.is_empty() && from > cut.from {
                let wait = from.minus(cut.from).and_then(Exact::span);
                edits.push(Edit::Empty(wait.ok_or(ErrorKind::TimeRange)?));
            }
            let is_whole = (from, to) == (placed.from, placed.to);
            let edit = if is_whole {
                Some(placed.edit)
            } else if matches!(placed.edit, Edit::Scaled { .. }) {
                return Err(ErrorKind::OtherSpeed(self.described.index));
            } else {
                self.clip_edit(&placed, from, to)
            };
            let edit = edit.ok_or(ErrorKind::TimeRange)?;
            Self::add(&mut edits, edit).ok_or(ErrorKind::TimeRange)?;
        }
        Self::end_with_something(&mut edits);
        Ok(Some(edits).filter(|edits| !edits.is_empty()))
    }

    /// Adds `edit` to the others. Two stretches of nothing in a row become one.
    fn add(edits: &mut Vec<Edit>, edit: Edit) -> Option<()> {
        match (edits.last_mut(), edit) {
            (Some(Edit::Empty(wait)), Edit::Empty(more)) => {
                *wait = Exact::of_span(*wait)?.plus(Exact::of_span(more)?)?.span()?;
            }
            _ => edits.push(edit),
        }
        Some(())
    }

    fn end_with_something(edits: &mut Vec<Edit>) {
        while let Some(Edit::Empty(_)) = edits.last() {
            edits.pop();
        }
    }

    /// Until when it can be told what is on without the packets that are missing. The last picture stays until
    /// the next one, but sound ends.
    pub(super) fn end_of_there(&self) -> i64 {
        if self.described.kind == Kind::Audio || self.available == 0 {
            return self.end;
        }
        let after_all = self.gaps.iter().filter(|gap| gap.end == i64::MAX);
        after_all.map(|gap| gap.start).min().unwrap_or(i64::MAX)
    }

    /// Shows nothing instead of packets that are missing, so that the others still play when they did.
    /// `None` if that can't be counted, or else whether `edits` need any of those. A picture that is missing
    /// between others does not leave a gap: the one before it stays.
    pub(super) fn blank_missing(&self, edits: &mut Vec<Edit>) -> Option<bool> {
        let until = self.shown(edits).map_or(i64::MAX, |shown| shown.end);
        if !self.gaps.iter().any(|gap| gap.start < until) {
            return Some(false);
        }
        let (_, last) = self.played.unwrap_or_default();
        let end = self.end_of_there();
        let mut left = Vec::with_capacity(edits.len());
        for edit in &*edits {
            let length = self.length_of(edit, last)?;
            let Some(start) = edit.start() else {
                Self::add(&mut left, *edit)?;
                continue;
            };
            // An old picture would stay until the next that is there.
            let gap = self.gaps.iter().find(|gap| gap.contains(&start));
            let from = gap.map_or(start, |gap| gap.end);
            let is_in_order = match edit {
                Edit::Hold { .. } => false,
                Edit::Scaled { rate, .. } => *rate > 0,
                _ => true,
            };
            let (wait, there) = if is_in_order {
                let wait = self
                    .presented(edit, from.saturating_sub(start))?
                    .min(length);
                let there = self.presented(edit, end.saturating_sub(from))?;
                (wait, there.min(length.minus(wait)?))
            } else if from == start && start < end {
                (Exact::ZERO, length)
            } else {
                (length, Exact::ZERO)
            };
            let nothing = |length: Exact| Some(Edit::Empty(length.span()?));
            if wait > Exact::ZERO {
                Self::add(&mut left, nothing(wait)?)?;
            }
            if there > Exact::ZERO {
                left.push(edit.with_start(from).with_length(there.span()?));
            }
            let blank = length.minus(wait)?.minus(there)?;
            if blank > Exact::ZERO {
                Self::add(&mut left, nothing(blank)?)?;
            }
        }
        Self::end_with_something(&mut left);
        *edits = left;
        Some(true)
    }

    /// The part of an edit from one time to another. `None` if it can't be counted.
    fn clip_edit(&self, placed: &Placed, from: Exact, to: Exact) -> Option<Edit> {
        let length = to.minus(from)?.span();
        Some(match placed.edit {
            Edit::Empty(_) => Edit::Empty(length?),
            Edit::Hold { at, .. } => Edit::Hold {
                at,
                length: length?,
            },
            Edit::Play { start, length: old }
            | Edit::Scaled {
                start, length: old, ..
            } => {
                let clock = self.clock();
                let skipped = from.minus(placed.from)?;
                let start = Exact::new(start, clock)?.plus(skipped)?.ticks_of(clock)?;
                // One that had no end still has none, unless this is one.
                let length = if old.is_none() && to == placed.to {
                    None
                } else {
                    Some(length?)
                };
                Edit::Play { start, length }
            }
        })
    }

    /// `edits` with lengths in ticks of `clock`. Rounding does not add up. What becomes too short for a tick is
    /// left out, which may be everything.
    pub(super) fn rounded(&self, edits: &[Edit], clock: Clock) -> Option<Vec<Edit>> {
        let (mut at, mut before) = (0_i64, 0);
        let mut rounded = Vec::with_capacity(edits.len());
        for &edit in edits {
            let exact = self.length_of(&edit, self.end)?;
            at = at.checked_add(exact.ticks_of(Clock::NANOSECONDS)?)?;
            let end = Exact::new(at, Clock::NANOSECONDS)?.ticks_of(clock)?;
            let length = Span::new(end.abs_diff(before), clock);
            before = end;
            if length.ticks > 0 {
                rounded.push(edit.with_length(length));
            }
        }
        Self::end_with_something(&mut rounded);
        Some(rounded)
    }

    /// Which packet times each of `edits` shows, to the nearest tick: from the first to before the second. Of
    /// one that runs backwards that is all of them.
    pub(super) fn shown_by_each(&self, edits: &[Edit]) -> impl Iterator<Item = Range<i64>> {
        edits.iter().filter_map(|edit| {
            let start = edit.start()?;
            let rate = match *edit {
                Edit::Hold { .. } => return Some(start..start.saturating_add(1)),
                Edit::Scaled { rate, .. } if rate < 0 => return Some(i64::MIN..i64::MAX),
                Edit::Scaled { rate, .. } => rate,
                _ => Exact::NORMAL,
            };
            let end = edit.length().and_then(|length| {
                let played = Exact::of_span(length)?.of_speed(rate)?;
                let end = Exact::new(start, self.clock())?.plus(played)?;
                end.ticks_of(self.clock())
            });
            Some(start..end.unwrap_or(i64::MAX))
        })
    }

    /// From the first time that any of `edits` shows to the last.
    pub(super) fn shown(&self, edits: &[Edit]) -> Option<Range<i64>> {
        let shown = self.shown_by_each(edits);
        shown.reduce(|all, next| all.start.min(next.start)..all.end.max(next.end))
    }

    /// The place of the picture that is on when `edits` start, and how much later it has to start so that they
    /// don't start within it. `None` if they don't, or another of them shows what would be lost.
    pub(super) fn cut_into(&self, edits: &[Edit]) -> Option<(usize, u64)> {
        // The rest, such as time codes, may count from when a packet starts.
        if !matches!(self.described.kind, Kind::Video | Kind::Subtitle) {
            return None;
        }
        let mut shown = self.shown_by_each(edits);
        let start = shown.next()?.start;
        let (place, on) = self.on_at(start)?;
        let is_needed = shown.any(|other| other.start < start && other.end > on);
        (on < start && !is_needed).then_some((place, start.abs_diff(on)))
    }

    /// The place of the packet at which decoding has to start to show what is on at `time`, and whether it
    /// can start there.
    pub(crate) fn decode_from(&self, time: i64) -> Option<(usize, bool)> {
        let (_, on) = self.on_at(time)?;
        let mut key = None;
        for (place, pts, is_key) in self.times() {
            if is_key && pts <= on {
                key = Some(place);
            }
            // Those after a later keyframe can do without this, but not one that is decoded before it.
            if pts >= on {
                break;
            }
        }
        Some((key.unwrap_or(0), key.is_some()))
    }

    /// Place and presentation time of the packet that is on at `time`, or of the first if none is yet. Of
    /// several that start at once it is the last.
    pub(crate) fn on_at(&self, time: i64) -> Option<(usize, i64)> {
        let mut on = None;
        for (place, pts, _) in self.times() {
            if !self.all.is_visible(place) {
                continue;
            }
            let best = on.get_or_insert((place, pts));
            let is_better = if best.1 <= time {
                (best.1..=time).contains(&pts)
            } else {
                pts < best.1
            };
            if is_better {
                *best = (place, pts);
            }
        }
        on
    }

    /// How long before what `edits` show first the packet starts that decoding has to start at. Less the time
    /// that they show nothing.
    pub(super) fn lead_in(&self, edits: &[Edit]) -> Option<Exact> {
        let clock = self.clock();
        let shown = self.shown(edits)?;
        let (place, _) = self.decode_from(shown.start)?;
        let (_, first, _) = self.times().find(|&(at, ..)| at == place)?;
        let later = self.cut_into(edits).filter(|&(on, _)| on == place);
        let first = first.saturating_add_unsigned(later.map_or(0, |(_, by)| by));
        let lead_in = Exact::new(shown.start.saturating_sub(first).max(0), clock)?;
        lead_in.minus(Self::wait(edits)?)
    }

    /// How long `edits` show nothing at first.
    pub(super) fn wait(edits: &[Edit]) -> Option<Exact> {
        match edits.first() {
            Some(&Edit::Empty(length)) => Exact::of_span(length),
            _ => Some(Exact::ZERO),
        }
    }

    /// The place to start at instead of `place`, so that the decoder has settled when it gets there. Nothing
    /// says so if it has not: the first sound is then silent or wrong.
    pub(crate) fn settled(&self, place: usize) -> usize {
        /// Bytes that an MP3 packet can refer back to.
        const RESERVOIR: u64 = 511;

        /// The most bytes at the start of an MP3 packet that are not sound: header, checksum and side
        /// information.
        const SIDE: u64 = 38;

        /// Packets to look back at. The shortest Opus ones last 2.5 ms, and MP3 ones that hold less than eight
        /// bytes of sound are not worth more.
        const MOST: usize = 64;

        let codec = self.described.setups.first().map(|setup| setup.codec);
        let packets = match (self.described.kind, codec) {
            (
                Kind::Audio,
                Some(Codec::Pcm | Codec::MuLaw | Codec::ALaw | Codec::Flac | Codec::Alac),
            ) => 0,
            (Kind::Audio, Some(Codec::Aac)) => 2,
            (Kind::Audio, Some(Codec::Opus | Codec::Mp3 | Codec::MpegAudio)) => usize::MAX,
            (Kind::Audio, _) => 1,
            _ => 0,
        };
        if packets < usize::MAX {
            return place.saturating_sub(packets);
        }

        let mut before = VecDeque::new();
        for packet in self.packets().take(place) {
            if before.len() == MOST {
                before.pop_front();
            }
            before.push_back((packet.duration.unwrap_or(0), packet.payload.stored_len()));
        }
        let count = if codec == Some(Codec::Opus) {
            // RFC 7845, 4.6: 80 ms.
            let needed = u64::from(self.clock().ticks_per_second()) * 80 / 1000;
            let needed = needed.max(self.timing.preroll);
            Self::enough(before.iter().rev().map(|&(ticks, _)| ticks), needed)
        } else {
            let sound = before.iter().rev();
            let sound = sound.map(|&(_, bytes)| bytes.saturating_sub(SIDE));
            // One more, whose second half is added to the first of the next.
            Self::enough(sound, RESERVOIR) + 1
        };
        place.saturating_sub(count)
    }

    /// How many of `amounts` come to `needed`.
    fn enough(amounts: impl Iterator<Item = u64>, needed: u64) -> usize {
        let sums = amounts.scan(0, |sum: &mut u64, amount| {
            let before = *sum;
            *sum = sum.saturating_add(amount);
            Some(before)
        });
        sums.take_while(|&before| before < needed).count()
    }
}
