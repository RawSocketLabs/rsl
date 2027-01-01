//! The edits of a new file, and the clock that their lengths are counted in.

use alloc::vec::Vec;
use core::iter;
use core::num::NonZeroU32;

use media_types::{Clock, Edit, Span};

use crate::encode::Atoms;
use crate::tables::LAST_TICK;
use crate::{Code, WriteError};

/// The largest number that divides both.
const fn common_divisor(mut a: u128, mut b: u128) -> u128 {
    while b > 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// A length of time as an exact number of seconds: a fraction in lowest terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Length {
    ticks: u128,

    /// How many ticks make a second. Never zero.
    per_second: u128,
}

impl Length {
    pub(crate) const fn new(ticks: u64, clock: Clock) -> Self {
        Self::reduced(ticks as u128, clock.ticks_per_second() as u128)
    }

    const fn reduced(ticks: u128, per_second: u128) -> Self {
        let divisor = common_divisor(ticks, per_second);
        Self {
            ticks: ticks / divisor,
            per_second: per_second / divisor,
        }
    }

    /// What is left of it after `other`, or `None` if that is not shorter. Both have to come from
    /// [`Length::new`], so that the products fit.
    fn after(self, other: Self) -> Option<Self> {
        let longer = self.ticks * other.per_second;
        let shorter = other.ticks * self.per_second;
        let left = longer.checked_sub(shorter).filter(|&left| left > 0)?;
        Some(Self::reduced(left, self.per_second * other.per_second))
    }

    /// Both one after the other. The same goes for these as in [`Length::after`].
    fn plus(self, other: Self) -> Self {
        let own = self.ticks * other.per_second;
        let more = other.ticks * self.per_second;
        Self::reduced(own + more, self.per_second * other.per_second)
    }

    /// The length in ticks of `clock`, rounded down.
    fn whole_ticks_of(self, clock: Clock) -> u128 {
        // Neither is over 64 bits.
        self.ticks * u128::from(clock.ticks_per_second()) / self.per_second
    }

    /// The length in ticks of `clock`, rounded up.
    pub(crate) fn ticks_of(self, clock: Clock) -> Option<u64> {
        let scaled = self.ticks.checked_mul(clock.ticks_per_second().into())?;
        u64::try_from(scaled.div_ceil(self.per_second)).ok()
    }
}

/// An edit as a new file will state it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    length: Length,

    /// Where it starts in the track, or −1 if nothing is shown.
    start: i64,

    /// Speed in 65,536ths of normal.
    rate: i32,
}

impl Row {
    const NORMAL: i32 = 0x1_0000;

    const fn empty(length: Length) -> Self {
        Self {
            length,
            start: -1,
            rate: Self::NORMAL,
        }
    }
}

/// Where a track of a file with fragments is in time.
///
/// Players that take a file fragment by fragment, such as browsers, know at most one edit, and only where it
/// starts. So a delay goes into the decode times if it can, and there is an edit only for what comes before
/// the start.
#[derive(Clone, Debug)]
pub(crate) struct Place {
    clock: Clock,

    /// How long nothing is shown at first, in whole ticks of `clock`, if decode times are to say so.
    wait: i64,

    /// The same for what an empty edit has to say.
    empty: Length,

    /// Whole ticks in `empty`.
    delay: i64,

    /// Packet time that is shown first.
    start: i64,

    /// How long it is shown from there on, if not to the end.
    length: Option<Length>,

    /// How far packet times are moved. It follows from the first packets.
    moved: i64,

    /// How much of the new file's track comes before what is shown.
    hidden: i64,
}

impl Place {
    /// For a track with these edits, of which there may be one that plays, and one before it that is empty.
    pub(crate) fn new(edits: &[Edit], clock: Clock) -> Result<Self, WriteError> {
        let exact = |span: Span| Length::new(span.ticks, span.clock);
        let nothing = Length::new(0, clock);
        let (empty, start, length) = match *edits {
            [] => (nothing, 0, None),
            [Edit::Play { start, length }] => (nothing, start, length),
            [Edit::Empty(wait), Edit::Play { start, length }] => (exact(wait), start, length),
            _ => return Err(WriteError::Edit),
        };
        let delay = i64::try_from(empty.whole_ticks_of(clock));
        Ok(Self {
            clock,
            wait: 0,
            empty,
            delay: delay.map_err(|_| WriteError::TimeRange)?,
            start,
            length: length.map(exact),
            moved: 0,
            hidden: start.max(0),
        })
    }

    /// The same for a track whose first packet decodes at `dts`, and the earliest is shown from `pts` on. That
    /// first one is put as early as the edits have it, or at 0 if that would be before. `None` if that is too
    /// far.
    pub(crate) fn begun(&self, dts: i64, pts: i64) -> Option<Self> {
        let mut begun = self.clone();
        // What comes before the start would be shown if it were put where the wait is.
        if pts >= self.start {
            let wait = Length::new(self.delay.unsigned_abs(), self.clock);
            let nothing = Length::new(0, self.clock);
            begun.wait = self.delay;
            begun.empty = self.empty.after(wait).unwrap_or(nothing);
            begun.delay = 0;
        }
        let as_edited = begun.wait.checked_sub(begun.start)?;
        let at = dts.checked_add(as_edited)?;
        begun.hidden = at.min(0).checked_neg()?;
        begun.moved = as_edited.checked_add(begun.hidden)?;
        Some(begun)
    }

    /// A packet time in the new file. Every packet has to be fit for this, which [`Self::check`] says.
    pub(crate) const fn of(&self, time: i64) -> i64 {
        time + self.moved
    }

    /// Says whether a packet that is shown from `pts` to `end` fits, and a sample after it that decodes at
    /// `next`.
    pub(crate) fn check(&self, pts: i64, end: i64, next: i64) -> Result<(), WriteError> {
        let last = LAST_TICK.cast_signed();
        let fits = |time: i64| {
            let to = time.checked_add(self.moved).filter(|&to| to <= last);
            to.is_some_and(|to| to.checked_sub(self.hidden).is_some())
        };
        if ![pts, end, next].into_iter().all(fits) {
            return Err(WriteError::TimeRange);
        }
        // It would be shown while the track waits, now or once it is made to last longer.
        if self.wait > 0 && pts < self.start {
            return Err(WriteError::Edit);
        }
        Ok(())
    }

    /// When a packet time is shown, in whole ticks. It is 0 for what comes before all that is.
    pub(crate) fn shown(&self, time: i64) -> u64 {
        let shown = self.of(time) - self.hidden;
        shown.max(0).unsigned_abs() + self.delay.unsigned_abs()
    }

    /// Undo the rounding of the leading empty edit in [`Self::shown`].
    /// A streaming movie clock can count both that edit and every track tick.
    pub(crate) fn boundary(&self, shown: u64, clock: Clock) -> Option<u64> {
        let ticks = shown.checked_sub(self.delay.unsigned_abs())?;
        let from_start = Length::new(ticks, self.clock).ticks_of(clock)?;
        self.empty.ticks_of(clock)?.checked_add(from_start)
    }

    /// How long it is shown, the wait included, if not to the end.
    fn shown_for(&self) -> Option<Length> {
        let wait = Length::new(self.wait.unsigned_abs(), self.clock);
        self.length.map(|length| length.plus(wait))
    }

    /// Its edits as the new file will state them. A length of 0 stands for all that follows, so there is no way
    /// to say that nothing is shown.
    pub(crate) fn timeline(&self) -> Result<Timeline, WriteError> {
        let mut rows = Vec::new();
        if self.empty.ticks > 0 {
            rows.push(Row::empty(self.empty));
        }
        let length = self.shown_for();
        if length.is_some_and(|length| length.ticks == 0) {
            return Err(WriteError::Edit);
        }
        if self.hidden > 0 || length.is_some() || !rows.is_empty() {
            rows.push(Row {
                length: length.unwrap_or(Length::new(0, self.clock)),
                start: self.hidden,
                rate: Row::NORMAL,
            });
        }
        Ok(Timeline(rows))
    }

    /// How long the track is as presented, in ticks of `clock`, if its last packet is shown until `end`.
    pub(crate) fn duration(&self, end: i64, clock: Clock) -> Option<u64> {
        let all = end
            .checked_add(self.moved)?
            .checked_sub(self.hidden)?
            .max(0)
            .unsigned_abs();
        let all = Length::new(all, self.clock);
        let shown = self.shown_for().unwrap_or(all).ticks_of(clock)?;
        self.empty.ticks_of(clock)?.checked_add(shown)
    }
}

/// The edits of one track.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Timeline(Vec<Row>);

impl Timeline {
    /// Works out what to state for `edits` of a track in which what is now at `origin` will be at 0. That
    /// is the first thing it shows, and the last ends at `end`. An empty list is for a track that needs
    /// no edits.
    pub(crate) fn new(
        edits: &[Edit],
        clock: Clock,
        origin: i64,
        end: i64,
    ) -> Result<Self, WriteError> {
        let whole = [Edit::Play {
            start: 0,
            length: None,
        }];
        let edits = match edits {
            [] if origin == 0 => return Ok(Self(Vec::new())),
            [] => &whole,
            edits => edits,
        };
        let exact = |span: Span| Length::new(span.ticks, span.clock);
        let place = |start: i64| {
            let start = start.checked_sub(origin).filter(|&start| start >= 0);
            start.ok_or(WriteError::Edit)
        };
        let mut rows = Vec::with_capacity(edits.len());
        for edit in edits {
            let row = match *edit {
                Edit::Empty(length) => Row::empty(exact(length)),
                // There is nothing to hold before the first packet.
                Edit::Hold { at, length } if at < origin => Row::empty(exact(length)),
                Edit::Hold { at, length } => Row {
                    length: exact(length),
                    start: place(at)?,
                    rate: 0,
                },
                Edit::Scaled {
                    start,
                    length: Some(length),
                    rate,
                } if !matches!(rate, 0 | Row::NORMAL) => Row {
                    length: exact(length),
                    start: place(start)?,
                    rate,
                },
                // Without a length, or at a rate that stands for another kind of edit.
                Edit::Scaled { .. } => return Err(WriteError::Edit),
                Edit::Play { start, length } => {
                    let first = start.max(origin);
                    let stated = length.map(exact);
                    let left = end.checked_sub(first).ok_or(WriteError::TimeRange)?;
                    let open = Length::new(left.max(0).unsigned_abs(), clock);
                    let mut length = stated.unwrap_or(open);
                    if first > start {
                        // Nothing is shown until then, which may be all there is.
                        let wait = Length::new(first.abs_diff(start), clock);
                        let shown = stated.map_or(Some(open), |stated| stated.after(wait));
                        let Some(shown) = shown else {
                            rows.push(Row::empty(length));
                            continue;
                        };
                        rows.push(Row::empty(wait));
                        length = shown;
                    }
                    Row {
                        length,
                        start: place(first)?,
                        rate: Row::NORMAL,
                    }
                }
            };
            rows.push(row);
        }
        Ok(Self(rows))
    }

    /// Count all edits and, for streaming, all track ticks without rounding.
    /// Keep the original movie clock if possible.
    pub(crate) fn clock(
        source: Clock,
        tracks: &[Self],
        clocks: impl Iterator<Item = Clock> + Clone,
    ) -> Result<Clock, WriteError> {
        let rates = tracks.iter().flat_map(|track| &track.0);
        let rates = rates.map(|row| row.length.per_second);
        let rates = rates.chain(clocks.map(|c| u128::from(c.ticks_per_second())));
        let own = u128::from(source.ticks_per_second());
        if rates.clone().all(|rate| own.is_multiple_of(rate)) {
            return Ok(source);
        }
        let clock = Self::multiple(iter::once(own).chain(rates.clone()));
        let clock = clock.or_else(|| Self::multiple(rates));
        clock.map(Clock::from).ok_or(WriteError::Clock)
    }

    /// The smallest number that all of `rates` divide, if there is one of 31 bits. Programs that take a
    /// clock for a signed number, as ffmpeg does, would misread a larger one.
    fn multiple(mut rates: impl Iterator<Item = u128>) -> Option<NonZeroU32> {
        let least = rates.try_fold(1, |all, rate| {
            let next = all / common_divisor(all, rate) * rate;
            (next <= i32::MAX.unsigned_abs().into()).then_some(next)
        })?;
        u32::try_from(least).ok().and_then(NonZeroU32::new)
    }

    /// How long the edits last together in ticks of `clock`, or `None` if there are none.
    pub(crate) fn duration(&self, clock: Clock) -> Result<Option<u64>, WriteError> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let mut lengths = self.0.iter().map(|row| row.length.ticks_of(clock));
        let sum = lengths.try_fold(0u64, |sum, length| sum.checked_add(length?));
        sum.map(Some).ok_or(WriteError::TimeRange)
    }

    pub(crate) const fn count(&self) -> usize {
        self.0.len()
    }

    /// How many bytes it takes to write, at most.
    pub(crate) const fn len(&self) -> usize {
        self.0.len() * 20
    }

    /// Writes `edts`, if there is any edit. [`Timeline::duration`] has to have worked for `clock`.
    pub(crate) fn write(&self, out: &mut Atoms, clock: Clock) {
        if self.0.is_empty() {
            return;
        }
        let rows = self.0.iter().map(|row| {
            let length = row.length.ticks_of(clock);
            let length = length.expect("its duration was worked out before");
            (length, row.start, row.rate)
        });
        let wide = rows.clone().any(|(length, start, _)| {
            u32::try_from(length).is_err() || i32::try_from(start).is_err()
        });
        let edts = out.open(Code::EDTS);
        let elst = out.open(Code::ELST);
        out.raw(&[u8::from(wide), 0, 0, 0]);
        out.count(self.0.len());
        for (length, start, rate) in rows {
            out.time(length, wide);
            if wide {
                out.raw(&start.to_be_bytes());
            } else {
                let start = i32::try_from(start).expect("it was found to fit");
                out.raw(&start.to_be_bytes());
            }
            out.raw(&rate.to_be_bytes());
        }
        out.close(elst);
        out.close(edts);
    }
}
