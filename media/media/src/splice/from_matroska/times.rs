//! When the frames of a Matroska file are on, in the exact times that MP4 has.
//!
//! Matroska rounds the time of each block, mostly to a millisecond, and only has the time that a frame is
//! presented at. The length of a frame of sound tells its exact time, and so does an even frame rate. The time
//! that a picture is decoded at follows from the order.

use media_types::{Clock, DecodeTimes, Edit, Grid, Span, Track as Timing};

use crate::exact::Exact;
use crate::splice::packets::Made;

/// A frame as the source has it. Times are in nanoseconds.
#[derive(Clone, Copy, Debug)]
pub(super) struct Frame {
    /// Offset of its first byte.
    pub(super) at: u64,

    pub(super) len: u32,

    /// When it is on, before the delay of the track is taken off.
    pub(super) pts: Option<i64>,

    /// How long it lasts, if its block says so.
    pub(super) length: Option<u64>,

    /// How many samples of sound it gives, if its first bytes say so.
    pub(super) samples: Option<u32>,

    /// How many samples come before it, if it says so too. This counts from some place that is not known.
    pub(super) before: Option<u64>,

    pub(super) key: bool,

    /// The block is for decoding only.
    pub(super) invisible: bool,

    /// Output and dependency information for a length-prefixed HEVC frame.
    pub(super) hevc: crate::hevc::Facts,
}

/// How the frames of a sound follow one another.
#[derive(Clone, Copy, Debug)]
pub(super) struct Rhythm {
    /// Samples in a second.
    pub(super) clock: Clock,

    /// The most samples that a frame has, if that is known, or 0.
    pub(super) longest: u32,

    /// How many samples a decoder drops at the start by itself.
    pub(super) skip: u32,

    /// How many nanoseconds of the first frame are not to be heard, besides those.
    pub(super) cut_before: u64,

    /// How many at the end of the last one are not.
    pub(super) cut_after: u64,
}

/// A track as an MP4 file is to have it.
#[derive(Debug)]
pub(super) struct Timeline {
    /// Its clock, and the edits that say when it is on. They count from the start of the file.
    pub(super) timing: Timing,

    pub(super) made: Vec<Made>,
}

impl Timeline {
    /// Rates of pictures to look for, in whole ones a second or 1000/1001 of that.
    const RATES: u32 = 1000;

    const MICROSECONDS: Clock = Clock::per_second(1_000_000);

    /// One of a track that has nothing to play.
    pub(super) fn empty() -> Self {
        Self {
            timing: Timing::new(Self::MICROSECONDS),
            made: Vec::new(),
        }
    }

    /// Sound, of which every frame starts where the one before it ends unless its time says otherwise by more
    /// than rounding can. One that doesn't say how long it is lasts until the next, or as long as the one before if
    /// that can't be told. The file starts at `zero`. `None` if a time can't be counted, the first frame has none, or
    /// no frame says how long it is.
    pub(super) fn of_sound(
        frames: &[Frame],
        rhythm: Rhythm,
        stored: &Timing,
        zero: i64,
    ) -> Option<Self> {
        let Some(first) = frames.first().map(|frame| frame.pts) else {
            return Some(Self::empty());
        };
        let (first, clock) = (first?, rhythm.clock);
        let samples = |time: i64| Clock::NANOSECONDS.convert(time, clock);
        let long = |time: u64| samples(i64::try_from(time).ok()?);

        // Times are rounded once, or twice if a delay was added to them.
        let grain = Exact::new(stored.grain, Clock::NANOSECONDS)?.ticks_of(clock)? + 1;
        let mut made: Vec<Made> = Vec::with_capacity(frames.len());
        let mut length = frames.iter().find_map(|frame| frame.samples)?;

        // Where the last frame starts that says how many samples come before it, and that number.
        let mut known = (0_i64, 0_u64);
        let mut is_guess = false;
        for frame in frames {
            length = frame.samples.unwrap_or(length);
            let expected = made
                .last()
                .map_or(Some(0), |last| last.pts.checked_add_unsigned(last.duration))?;
            let said = frame.pts.and_then(|pts| samples(pts.checked_sub(first)?));
            let slack = if is_guess {
                grain
            } else {
                grain.max((2 * grain).min(i64::from(length / 2)))
            };
            let is_later = |said: &i64| made.last().is_none_or(|last| *said > last.pts);
            let is_off = |said: &i64| said.abs_diff(expected) > slack.unsigned_abs();
            let counted = frame.before.and_then(|before| {
                let since = i64::try_from(before.checked_sub(known.1)?).ok()?;
                let pts = known.0.checked_add(since)?;
                // Files that were put together of others can start to count again.
                let is_near = said?.abs_diff(pts) <= (2 * grain).unsigned_abs();
                is_near.then_some(pts)
            });
            // If there is any doubt, a count of samples is better than a time.
            let counted = counted.filter(|_| is_guess || said.is_some_and(|said| is_off(&said)));
            let said = said.filter(is_off);
            let pts = counted.filter(is_later).or(said.filter(is_later));
            let pts = pts.unwrap_or(expected);
            if let Some(last) = made.last_mut().filter(|_| is_guess) {
                // It can start later than it was taken to, but not be longer than any other.
                let most = last.duration.max(rhythm.longest.into());
                let lasts = pts.abs_diff(last.pts);
                if lasts <= most.saturating_add(grain.unsigned_abs()) {
                    last.duration = lasts;
                }
            }
            is_guess = frame.samples.is_none();
            known = frame.before.map_or(known, |before| (pts, before));
            made.push(Made {
                at: frame.at,
                pts,
                dts: pts,
                duration: length.into(),
                len: frame.len,
                key: true,
                invisible: frame.invisible,
            });
        }

        let delay = long(stored.delay)?;
        let skip = delay.max(rhythm.skip.into());
        let start = skip.checked_add(long(rhythm.cut_before)?)?;
        let offset = samples(first.checked_sub(zero)?)?.checked_add(start.checked_sub(delay)?)?;
        let last = made.last()?;
        let ends = last.pts.checked_add_unsigned(last.duration)?;
        let end = ends.checked_sub(long(rhythm.cut_after)?)?;
        let mut timing = Timing::new(clock);
        timing.preroll = long(stored.preroll)?.unsigned_abs();
        Self { timing, made }.starting(Exact::new(offset, clock)?, start, end)
    }

    /// A best-effort remux can infer a missing frame length or recover
    /// from bad timestamps. Encoding a synchronized track needs a known
    /// sample count and a continuous clock before clipping the source.
    pub(super) fn preserves_sound(&self, frames: &[Frame], grain: u32) -> bool {
        let Some(start) = frames.first().and_then(|f| f.pts) else {
            return false;
        };
        let clock = self.timing.clock;
        let scale = |nanos| Clock::NANOSECONDS.convert(nanos, clock);
        let slack = scale(i64::from(grain))
            .unwrap_or(0)
            .unsigned_abs()
            .saturating_add(1)
            * 2;
        let mut expected = 0_i64;
        if self.made.len() != frames.len() {
            return false;
        }
        for (frame, made) in frames.iter().zip(&self.made) {
            if made.pts != expected || frame.samples.map(u64::from) != Some(made.duration) {
                return false;
            }
            if let Some(at) = frame.pts
                && at
                    .checked_sub(start)
                    .and_then(scale)
                    .is_none_or(|t| t.abs_diff(expected) > slack)
            {
                return false;
            }
            let Some(end) = expected.checked_add_unsigned(made.duration) else {
                return false;
            };
            expected = end;
        }
        true
    }

    /// Pictures, or anything else that is on until the next. The `delay` is taken off every time.
    /// Only the last can end sooner: a duration that leaves nothing on for a while has no place in MP4 without
    /// more edits, and players keep the picture on anyway.
    /// `None` if a time can't be counted, or a frame has none.
    pub(super) fn of_pictures(
        frames: &[Frame],
        stored: &Timing,
        delay: u64,
        zero: i64,
    ) -> Option<Self> {
        let stored_pts: Option<Vec<_>> = frames.iter().map(|frame| frame.pts).collect();
        let stored_pts = stored_pts?;
        let Some((place, &first)) = stored_pts.iter().enumerate().min_by_key(|&(_, t)| t) else {
            return Some(Self::empty());
        };

        // An open GOP cut may include skipped pictures with earlier timestamps.
        let (index, shown) = if frames[place].hevc.suppressed {
            stored_pts
                .iter()
                .copied()
                .enumerate()
                .filter(|(i, _)| !frames[*i].hevc.suppressed)
                .min_by_key(|&(_, t)| t)?
        } else {
            (place, first)
        };
        let even = Self::grid(stored).and_then(|grid| {
            let pts = grid.snap(stored, first, &stored_pts)?;
            let mut sorted = pts.clone();
            sorted.sort_unstable();
            let is_one_each = sorted.windows(2).all(|two| two[0] != two[1]);
            is_one_each.then_some((grid, pts))
        });
        let (clock, frame, pts) = if let Some((grid, pts)) = even {
            (grid.clock, Some(u64::from(grid.frame)), pts)
        } else {
            let clock = Self::ticks(stored);
            let since = |pts: i64| Clock::NANOSECONDS.convert(pts.checked_sub(first)?, clock);
            let pts: Option<Vec<_>> = stored_pts.into_iter().map(since).collect();
            (clock, None, pts?)
        };

        // The last one that is shown need not be the last to be decoded.
        let visible = || {
            pts.iter()
                .enumerate()
                .filter(|(i, _)| !frames[*i].hevc.suppressed)
        };
        let (last, &latest) = visible().max_by_key(|&(_, pts)| pts)?;
        let ticks = |length: u64| {
            let ticks = Clock::NANOSECONDS.convert(i64::try_from(length).ok()?, clock)?;
            Some(ticks.unsigned_abs())
        };
        let said = frames[last].length.and_then(ticks);
        // It may stay for longer than the others, and that is rounded too.
        let grain = ticks(stored.grain.into())? + 1;
        let said = said.map(|said| {
            let whole = frame.map(|frame| said.saturating_add(frame / 2) / frame * frame);
            let is_near = |whole: &u64| *whole > 0 && whole.abs_diff(said) <= grain;
            whole.filter(is_near).unwrap_or(said)
        });
        let before = visible()
            .map(|(_, time)| time)
            .filter(|&&time| time < latest)
            .max();
        let before = before.map(|before| latest.abs_diff(*before));
        let usual = frame.or(stored.frame.and_then(ticks)).or(before);
        // A picture that lasts no time would never be shown.
        let length = said.or(usual).unwrap_or(0).max(1);

        // Retain all samples in decoding order, but start the edit on the
        // snapped time of the first picture that can actually be shown.
        let start = pts[index];
        let decoded = DecodeTimes::from_presentation(&pts)?.times;
        let nexts = decoded.iter().skip(1).copied().map(Some).chain([None]);
        let made = frames.iter().zip(pts).zip(decoded.iter().zip(nexts));
        let made = made.map(|((frame, pts), (&dts, next))| Made {
            at: frame.at,
            pts,
            dts,
            duration: next.map_or(length, |next| next.abs_diff(dts)),
            len: frame.len,
            key: frame.key,
            invisible: frame.invisible || frame.hevc.suppressed,
        });
        let made = made.collect();
        let since = Exact::new(shown.checked_sub(zero)?, Clock::NANOSECONDS)?;
        let offset = since.minus(Exact::new(delay, Clock::NANOSECONDS)?)?;
        let end = latest.checked_add_unsigned(length)?;
        let timing = Timing::new(clock);
        Self { timing, made }.starting(offset, start, end)
    }

    /// Makes it play from `start` until `end` in its own time, `offset` after the file starts.
    fn starting(mut self, offset: Exact, start: i64, end: i64) -> Option<Self> {
        let clock = self.timing.clock;
        let mut start = start;
        if offset > Exact::ZERO {
            self.timing.edits.push(Edit::Empty(offset.span()?));
        } else {
            let before = Exact::ZERO.minus(offset)?.ticks_of(clock)?;
            start = start.checked_add(before)?;
        }
        if start >= end {
            return Some(Self::empty());
        }
        let ends = self.made.iter();
        let ends = ends.filter_map(|made| made.pts.checked_add_unsigned(made.duration));
        let is_all = ends.max() == Some(end);
        let length = (!is_all).then(|| Span::new(end.abs_diff(start), clock));
        self.timing.edits.push(Edit::Play { start, length });
        Some(self)
    }

    /// The frame rate that the track declares, if it is one that people use.
    fn grid(stored: &Timing) -> Option<Grid> {
        const SECOND: u64 = 1_000_000_000;
        let frame = stored.frame?;
        let rates = (1..=Self::RATES).flat_map(|rate| [(rate, 1000), (rate, 1001)]);
        let mut grids = rates.filter(|&(rate, parts)| {
            let per_second = u64::from(rate) * 1000;
            let exact = u64::from(parts) * SECOND;
            let said = frame.checked_mul(per_second);
            said.is_some_and(|said| said.abs_diff(exact) <= per_second)
        });
        let (rate, parts) = grids.next()?;
        Some(Grid::new(Clock::per_second(rate * 1000), parts))
    }

    /// A clock that counts the times of the source as they are, if there is one.
    fn ticks(stored: &Timing) -> Clock {
        const SECOND: u32 = 1_000_000_000;
        let grain = stored.grain;
        if grain > 0 && SECOND.is_multiple_of(grain) {
            Clock::per_second(SECOND / grain)
        } else {
            Self::MICROSECONDS
        }
    }
}
