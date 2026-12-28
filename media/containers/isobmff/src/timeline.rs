//! The edits of a new file, and the clock that their lengths are counted in.

use alloc::vec::Vec;
use core::iter;
use core::num::NonZeroU32;

use media_types::{Clock, Edit, Span};

use crate::encode::Atoms;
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

    /// The clock that all the edits of a movie can be counted in without rounding. It is the source's
    /// if that will do, or else one as near to it as possible.
    pub(crate) fn clock(source: Clock, tracks: &[Self]) -> Result<Clock, WriteError> {
        let rates = tracks.iter().flat_map(|track| &track.0);
        let rates = rates.map(|row| row.length.per_second);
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
