//! What goes into a new MP4 file with fragments, and in which.
//!
//! Browsers are given such a file piece by piece. They throw away frames that are not to be shown, and what is
//! left can't be decoded without them. So nothing of a picture is hidden here: video starts with a keyframe and
//! ends with the last picture that another one needs, even if that is earlier or later than was asked for.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::iter::Peekable;
use std::ops::Range;
use std::time::Duration;

use media_isobmff::{Code, Index, WriteError};
use media_types::{Clock, Edit, Packet};

use super::lane::{Lane, Plain};
use super::take::Take;
use super::{Cut, Part, Splice};
use crate::exact::Exact;
use crate::survey::{Lane as Shape, MOST, Shown, Span, Survey, Take as Taken};
use crate::{Caveat, ErrorKind, Kind};

/// A track that plays in one part.
struct Strip<'a> {
    lane: Lane<'a>,
    plays: Plain,

    /// Whether it needs packets that are missing in the source.
    is_short: bool,
}

/// What is taken of a video track: whole pictures, from a keyframe on.
struct Pictures {
    /// Where their packets are in the track.
    places: Range<usize>,

    /// When the first starts, on the source's timeline.
    from: Exact,

    /// When the last ends.
    to: Exact,

    /// When it would have ended if no other picture needed any after that.
    wanted: Exact,
}

/// The fragment boundary retains the fraction discarded for interleaving.
/// Two rounded-down timestamps can overstate an interval by almost 1 ns.
#[derive(Clone, Copy)]
struct Boundary {
    /// Whole nanoseconds, rounded towards negative infinity.
    nanos: i128,

    /// Fractional nanosecond in units of 1 / rate.
    remainder: u128,

    /// Product of at most two u32 clock rates. Cross products fit in u128.
    rate: u128,
}

impl Boundary {
    /// Add any initial wait before rounding, even when it has a separate
    /// movie clock. Each product uses at most 64 + 32 + 30 bits, so
    /// their sum fits in a signed 128-bit numerator.
    fn of(packet: &Packet, start: i64, clock: Clock, wait: Option<media_types::Span>) -> Self {
        // An untimed packet is refused when added to the index. Hidden
        // audio stays with the first audible sample.
        let ticks = i128::from(packet.dts.unwrap_or(start)) - i128::from(start);
        let ticks = if packet.pts < Some(start) {
            ticks.max(0)
        } else {
            ticks
        };
        let rate = i128::from(clock.ticks_per_second());
        let (ticks, rate) = if let Some(wait) = wait {
            let other = i128::from(wait.clock.ticks_per_second());
            (ticks * other + i128::from(wait.ticks) * rate, rate * other)
        } else {
            (ticks, rate)
        };
        let scaled = ticks * 1_000_000_000;
        Self {
            nanos: scaled.div_euclid(rate),
            remainder: scaled.rem_euclid(rate).unsigned_abs(),
            rate: rate.unsigned_abs(),
        }
    }

    /// A positive interval of at least this many nanoseconds. Compare
    /// the fractions only for a tie, including two times in the same ns.
    fn reaches(self, start: Self, minimum: i128) -> bool {
        let elapsed = self.nanos - start.nanos;
        if elapsed != minimum {
            return elapsed > minimum;
        }
        let now = self.remainder * start.rate;
        let before = start.remainder * self.rate;
        now > before || (now == before && minimum > 0)
    }
}

/// The packets of a track on their way into fragments.
pub(super) struct Queue<I: Iterator<Item = Packet>> {
    pub(super) packets: Peekable<I>,

    clock: Clock,

    /// The time of the first packet that is shown.
    start: i64,

    /// Exact duration of any leading empty edit.
    wait: Option<media_types::Span>,

    /// Whether some of its packets were taken already.
    has_begun: bool,
}

impl<'a> Strip<'a> {
    /// `None` if nothing of it plays, or nothing from `from` until `to` if it is to be `cut`.
    fn new(mut lane: Lane<'a>, asked: Cut, is_cut: bool) -> Result<Option<Self>, ErrorKind> {
        if lane.described.kind == Kind::Video {
            lane.end_at_damage();
        }
        let Some(plays) = lane.plain()? else {
            return Ok(None);
        };
        let mut strip = Self {
            lane,
            plays,
            is_short: false,
        };
        strip.end_with_what_is_there(asked.to)?;
        let is_outside =
            strip.plays.to <= asked.from || asked.to.is_some_and(|to| to <= strip.plays.from);
        let is_over = !strip.plays.is_open && strip.plays.to <= strip.plays.from;
        if is_over || is_cut && is_outside {
            return Ok(None);
        }
        // Edits are often counted on a slower clock than the track.
        strip.plays.to = strip.plays.to.max(strip.plays.from);
        Ok(Some(strip))
    }

    /// Makes it end before what is missing in the source, if it would play any of that before `to`.
    fn end_with_what_is_there(&mut self, to: Option<Exact>) -> Result<(), ErrorKind> {
        let clock = self.lane.clock();
        let until = to.map_or(self.plays.to, |to| to.min(self.plays.to));
        let until = until.minus(self.plays.shift).ok_or(ErrorKind::TimeRange)?;
        let until = until.ticks_of(clock).unwrap_or(i64::MAX);
        if !self.lane.is_short(until) {
            return Ok(());
        }
        let there = self.lane.end_of_there();
        if there < i64::MAX {
            self.plays.to = self.plays.to.min(self.on(there)?);
        }
        self.plays.is_open = false;
        self.is_short = true;
        Ok(())
    }

    fn is_video(&self) -> bool {
        self.lane.described.kind == Kind::Video
    }

    /// When a time of the track is, on the source's timeline.
    fn on(&self, pts: i64) -> Result<Exact, ErrorKind> {
        let time = Exact::new(pts, self.lane.clock());
        let time = time.and_then(|time| time.plus(self.plays.shift));
        time.ok_or(ErrorKind::TimeRange)
    }

    /// When each of its pictures is on.
    fn shape(&self) -> Result<Shape, ErrorKind> {
        let tick = |time: Exact| time.ticks_of(Clock::NANOSECONDS);
        let tick = |time| tick(time).ok_or(ErrorKind::TimeRange);
        let mut pictures = Vec::new();
        for (at, packet) in self.lane.packets().enumerate() {
            let start = packet.pts.ok_or(self.refused(WriteError::Untimed))?;
            let end = start.checked_add_unsigned(packet.duration.unwrap_or(0));
            let end = self.on(end.ok_or(ErrorKind::TimeRange)?)?;
            pictures.push(Shown::new(
                tick(self.on(start)?)?..tick(end)?,
                packet.key,
                self.lane.all.is_visible(at),
            ));
        }
        let end = tick(self.plays.to)?;
        Shown::last_until_next(&mut pictures);
        if let Some(last) = pictures
            .iter_mut()
            .filter(|shown| !shown.suppressed)
            .max_by_key(|shown| shown.from)
        {
            last.to = last.to.max(end);
        }
        // The last picture may be said to last no time, but not to start when the others are over.
        let mut shown = pictures.iter();
        let is_all = self.plays.is_open || shown.all(|shown| shown.from < end && shown.to <= end);
        let window = tick(self.plays.from)?..if is_all { i64::MAX } else { end };
        Ok(Shape::new(Kind::Video, pictures, 0, 1, window))
    }

    fn refused(&self, reason: WriteError) -> ErrorKind {
        ErrorKind::refused(Some(self.lane.described.index), reason)
    }

    /// The time that a survey has as this many nanoseconds, if it is when `cut`, the track or a picture of it
    /// starts or ends.
    fn unrounded(&self, nanoseconds: i64, cut: Cut) -> Option<Exact> {
        let is_it = |time: &Exact| time.ticks_of(Clock::NANOSECONDS) == Some(nanoseconds);
        let known = [Some(cut.from), Some(self.plays.from), Some(self.plays.to)];
        let mut known = known.into_iter().chain([cut.to]).flatten();
        let pictures = self.lane.packets().flat_map(|packet| {
            let end = packet.pts.zip(packet.duration);
            let end = end.and_then(|(pts, ticks)| pts.checked_add_unsigned(ticks));
            [packet.pts, end]
        });
        let mut pictures = pictures.flatten().filter_map(|time| self.on(time).ok());
        known.find(is_it).or_else(|| pictures.find(is_it))
    }

    /// What `taken` has of it. `None` if that is nothing. `cut` starts where the new file does.
    fn pictures(&self, survey: &Survey, taken: &Taken, cut: Cut) -> Option<Pictures> {
        let track = self.lane.described.index;
        let shown = (0..self.lane.available).map_while(|at| Some((at, survey.shown(track, at)?)));
        let taken = shown.filter_map(|(at, shown)| Some((at, taken.times(at, shown)?, shown)));
        let mut places: Option<Range<usize>> = None;
        let (mut first, mut last) = (i64::MAX, (i64::MIN, i64::MIN));
        for (at, times, shown) in taken {
            places = Some(places.map_or(at, |places| places.start)..at + 1);
            if shown.suppressed {
                continue;
            }
            first = first.min(times.start);
            last = last.max((times.start, shown.to));
        }

        let exact = |time| {
            let exact = self.unrounded(time, cut);
            exact.or_else(|| Exact::new(time, Clock::NANOSECONDS))
        };
        let wanted = cut.to.map_or(self.plays.to, |to| to.min(self.plays.to));
        let to = if exact(last.0)? < wanted {
            wanted
        } else {
            // It ends with the picture, which stays until the next one.
            exact(last.1)?.max(wanted)
        };
        Some(Pictures {
            places: places?,
            from: exact(first)?,
            to,
            wanted,
        })
    }

    /// The same track as a part of a file that starts at `origin`, if it is to play from one time to another.
    fn part(
        self,
        origin: Exact,
        (from, to): (Exact, Exact),
        pictures: Option<Range<usize>>,
    ) -> Result<Part<'a>, ErrorKind> {
        let is_open = self.plays.is_open && to == self.plays.to;
        let edits = if is_open || from < to {
            let wait = from.minus(origin);
            let edits = wait.and_then(|wait| self.edits(wait, (from, to), is_open));
            Some(edits.ok_or(ErrorKind::TimeRange)?)
        } else {
            None
        };
        Ok(Part {
            lane: self.lane,
            edits,
            is_short: self.is_short,
            pictures,
        })
    }

    /// The time of the track that is on at `from`, to the nearest tick. If that would be the next picture
    /// already, or `end`, it is the tick before.
    fn start(&self, from: Exact, end: Exact) -> Option<i64> {
        let clock = self.lane.clock();
        let start = from.minus(self.plays.shift)?;
        let (nearest, before) = (start.ticks_of(clock)?, start.whole_ticks_of(clock)?);
        let is_other = nearest > before
            && self.is_video()
            && (Exact::new(nearest, clock)? >= end.minus(self.plays.shift)?
                || self.lane.times().any(|(_, pts, _)| pts == nearest));
        Some(if is_other { before } else { nearest })
    }

    /// Shows nothing for a time, and then what is on from one time to another, or to the end if it `is_open`.
    fn edits(&self, wait: Exact, (from, to): (Exact, Exact), is_open: bool) -> Option<Vec<Edit>> {
        let mut edits = Vec::new();
        if wait > Exact::ZERO {
            edits.push(Edit::Empty(wait.span()?));
        }
        let start = self.start(from, to)?;
        let from = if self.is_video() {
            // The last picture is on until its end, even if the first starts a part of a tick early or late.
            self.on(start).ok()?
        } else {
            from
        };
        let length = if is_open {
            None
        } else {
            Some(to.minus(from)?.span()?)
        };
        edits.push(Edit::Play { start, length });
        Some(edits)
    }
}

impl<'a> Splice<'a> {
    /// Works out what plays of each track in a file with fragments, when that starts, and what was cut instead of
    /// `cut` for it.
    pub(super) fn parts_in_fragments(
        &self,
        indices: &[u32],
        cut: Option<Cut>,
        caveats: &mut Vec<Caveat>,
    ) -> Result<(Vec<Part<'a>>, Exact, Option<Cut>), ErrorKind> {
        let start = self.start.ok_or(ErrorKind::TimeRange)?;
        let asked = cut.unwrap_or(Cut {
            from: start,
            to: None,
        });
        let mut strips = Vec::new();
        for &track in indices {
            let strip = Strip::new(self.lane(track as usize), asked, cut.is_some())?;
            if strip.is_none() {
                caveats.push(Caveat::LeftOut { track });
            }
            strips.extend(strip);
        }

        let mut pictures = self.whole_pictures(&strips, asked, caveats)?;
        let videos = || pictures.iter().flatten();
        let from = videos()
            .map(|video| video.from)
            .fold(asked.from, Exact::min);
        let mut after = Exact::ZERO;
        for video in videos() {
            let longer = video.to.minus(video.wanted);
            after = after.max(longer.ok_or(ErrorKind::TimeRange)?);
        }
        let before = asked.from.minus(from).ok_or(ErrorKind::TimeRange)?;
        let (before, after) = (before.duration(), after.duration());
        if before + after > Duration::ZERO {
            caveats.insert(0, Caveat::Wider { before, after });
        }
        // Whatever is with the pictures is taken too.
        let to = asked.to;
        let to = to.map(|to| videos().map(|video| video.to).fold(to, Exact::max));

        let origin = if cut.is_some() {
            from
        } else {
            from.min(Exact::ZERO)
        };
        let mut parts = Vec::new();
        for (mut strip, pictures) in strips.into_iter().zip(&mut pictures) {
            let part = if let Some(pictures) = pictures.take() {
                let times = (pictures.from, pictures.to);
                strip.part(origin, times, Some(pictures.places))
            } else if strip.is_video() {
                // That was said already.
                continue;
            } else {
                // More of it may be missing before the pictures end.
                strip.end_with_what_is_there(to)?;
                let plays = strip.plays;
                let to = to.map_or(plays.to, |to| to.min(plays.to));
                strip.part(origin, (plays.from.max(from), to), None)
            };
            parts.push(part?);
        }
        Ok((parts, origin, cut.map(|_| Cut { from, to })))
    }

    /// Works out which pictures to take of those tracks that are video.
    fn whole_pictures(
        &self,
        strips: &[Strip<'_>],
        asked: Cut,
        caveats: &mut Vec<Caveat>,
    ) -> Result<Vec<Option<Pictures>>, ErrorKind> {
        let videos = || strips.iter().filter(|strip| strip.is_video());
        let count = videos().map(|strip| strip.lane.available);
        if count.fold(0, usize::saturating_add) > MOST {
            return Err(ErrorKind::refused(None, WriteError::TooMany(Code::TRUN)));
        }
        let mut shapes: Vec<_> = self.tracks.iter().map(|_| Shape::empty()).collect();
        for strip in videos() {
            shapes[strip.lane.described.index as usize] = strip.shape()?;
        }
        let kept: Vec<_> = videos().map(|strip| strip.lane.described.index).collect();
        if kept.is_empty() {
            return Ok(strips.iter().map(|_| None).collect());
        }

        let tick = |time: Exact| time.ticks_of(Clock::NANOSECONDS);
        let tick = |time| tick(time).ok_or(ErrorKind::TimeRange);
        let from = tick(asked.from)?;
        let span = Span {
            zero: from,
            from,
            to: asked.to.map(tick).transpose()?,
        };
        let survey = Survey::of(shapes, 1);
        let cut = survey.take(span, &kept)?;
        // How much wider it is can be told exactly from the pictures.
        let is_other = |caveat: &Caveat| !matches!(caveat, Caveat::Wider { .. });
        caveats.extend(cut.caveats.into_iter().filter(is_other));
        // The others may start with a picture of the first.
        let from = videos().find_map(|strip| strip.unrounded(cut.from, asked));
        let from = from.unwrap_or(asked.from);
        let to = asked.to;
        let pictures = strips.iter().map(|strip| {
            let taken = cut.takes[strip.lane.described.index as usize].as_ref()?;
            strip.pictures(&survey, taken, Cut { from, to })
        });
        Ok(pictures.collect())
    }

    /// Adds the packets of all tracks in the order they are decoded, so that each fragment has what plays at about
    /// the same time. A new one starts with a keyframe of the first video track, or with any packet as long as
    /// there is no video, once the last has gone on for `at_least` this long. If that is zero, each keyframe
    /// starts one, and without video each second does.
    pub(super) fn add_in_fragments(
        index: &mut Index,
        takes: &[Take<'_>],
        at_least: Duration,
        shift: i64,
    ) -> Result<(), ErrorKind> {
        let lead = takes.iter().position(Take::is_video);
        let mut queues: Vec<_> = takes.iter().map(Queue::new).collect();
        let nexts = queues.iter_mut().zip(0..);
        let nexts = nexts.filter_map(|(queue, place)| Some(Reverse((queue.next_time()?, place))));
        let mut nexts: BinaryHeap<Reverse<(i128, u32)>> = nexts.collect();

        let without_video = if at_least.is_zero() {
            Duration::from_secs(1)
        } else {
            at_least
        };
        let nanoseconds = |length: Duration| i128::try_from(length.as_nanos()).unwrap_or(i128::MAX);
        let (at_least, without_video) = (nanoseconds(at_least), nanoseconds(without_video));
        let mut since = None;
        while let Some(Reverse((time, place))) = nexts.pop() {
            let is_led = lead.is_some_and(|lead| {
                let video = &mut queues[lead];
                video.has_begun && video.packets.peek().is_some()
            });
            let queue = &mut queues[place as usize];
            let Some(mut packet) = queue.packets.next() else {
                continue;
            };
            let (can_start, at_least) = if lead == Some(place as usize) {
                (packet.key, at_least)
            } else {
                // What a decoder needs before the first sound that is heard stays with that.
                let is_heard = packet.pts >= Some(queue.start) || !queue.has_begun;
                (!is_led && is_heard, without_video)
            };
            let now = || Boundary::of(&packet, queue.start, queue.clock, queue.wait);
            let since = since.get_or_insert_with(now);
            if can_start && time - since.nanos >= at_least {
                let next = now();
                if next.reaches(*since, at_least) {
                    index.start_fragment();
                    *since = next;
                }
            }
            queue.has_begun = true;
            if lead == Some(place as usize) && queue.packets.peek().is_none() {
                // The last pictures are decoded a little before the sound that goes with them.
                *since = now();
            }
            // Keep the split decisions on the original clocks. Only
            // the output index needs the common DASH origin.
            if shift != 0 {
                for stamp in [&mut packet.dts, &mut packet.pts] {
                    let time = stamp
                        .and_then(|t| t.checked_add(shift))
                        .ok_or(ErrorKind::TimeRange)?;
                    *stamp = Some(time);
                }
            }
            let refused = |reason| ErrorKind::refused(Some(packet.track), reason);
            index.add(place, &packet).map_err(refused)?;
            nexts.extend(queue.next_time().map(|time| Reverse((time, place))));
        }
        Ok(())
    }
}

impl<'a> Queue<Box<dyn Iterator<Item = Packet> + 'a>> {
    pub(super) fn new(take: &Take<'a>) -> Self {
        let wait = match take.edits.first() {
            Some(&Edit::Empty(length)) => Some(length),
            _ => None,
        };
        let packets: Box<dyn Iterator<Item = Packet>> = Box::new(take.packets());
        Self {
            packets: packets.peekable(),
            clock: take.lane.clock(),
            start: take.edits.iter().find_map(Edit::start).unwrap_or(0),
            wait,
            has_begun: false,
        }
    }
}

impl<I: Iterator<Item = Packet>> Queue<I> {
    /// When the next packet is decoded in the new file, in nanoseconds. Of one that is not to be heard it is when
    /// the first is that is, so that all of those stay together.
    pub(super) fn next_time(&mut self) -> Option<i128> {
        let next = self.packets.peek()?;
        Some(Boundary::of(next, self.start, self.clock, self.wait).nanos)
    }
}

#[cfg(test)]
mod tests {
    use super::Boundary;

    #[test]
    fn compare_the_subnanosecond_parts_on_their_own_clocks() {
        let start = Boundary {
            nanos: -1,
            remainder: 2,
            rate: 3,
        };
        let mut next = Boundary {
            nanos: 0,
            remainder: 3,
            rate: 6,
        };
        assert!(!next.reaches(start, 1));
        next.remainder = 4;
        assert!(next.reaches(start, 1));
        next.nanos = -1;
        assert!(!next.reaches(start, 0));
        next.remainder = 5;
        assert!(next.reaches(start, 0));
    }
}
