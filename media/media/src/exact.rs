//! Times that are never rounded.

use std::cmp::Ordering;
use std::ops::Range;
use std::time::Duration;

use media_types::{Clock, Span};

use crate::Moment;

/// A time as a fraction of a second in lowest terms, so that times on different clocks can be added and
/// compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Exact {
    ticks: i128,

    /// How many make a second: above zero and below 2^63, so that comparing never overflows.
    per_second: i128,
}

impl Exact {
    pub(crate) const ZERO: Self = Self {
        ticks: 0,
        per_second: 1,
    };

    /// How far before a time a picture may start to be taken for the one that was meant.
    pub(crate) const BEFORE: Duration = Duration::from_micros(500);

    /// It has to start less than this after it. Times are often cut off after the third digit.
    pub(crate) const AFTER: Duration = Duration::from_millis(1);

    /// Normal speed, as [`Edit::Scaled`](media_types::Edit::Scaled) counts it.
    pub(crate) const NORMAL: i32 = 1 << 16;

    /// `None` if it can't be counted.
    pub(crate) fn new(ticks: impl Into<i128>, clock: Clock) -> Option<Self> {
        Self::reduced(ticks.into(), clock.ticks_per_second().into())
    }

    pub(crate) fn of_moment(moment: Moment) -> Option<Self> {
        Self::new(moment.ticks, moment.clock)
    }

    pub(crate) fn of_span(span: Span) -> Option<Self> {
        Self::new(span.ticks, span.clock)
    }

    pub(crate) fn of_duration(duration: Duration) -> Option<Self> {
        Self::new(duration.as_nanos().cast_signed(), Clock::NANOSECONDS)
    }

    fn reduced(ticks: i128, per_second: i128) -> Option<Self> {
        let divisor = Self::common_divisor(ticks.unsigned_abs(), per_second.unsigned_abs());
        let divisor = divisor.cast_signed();
        let per_second = per_second / divisor;
        (per_second < 1 << 63).then_some(Self {
            ticks: ticks / divisor,
            per_second,
        })
    }

    /// The largest number that divides both. `b` is not zero.
    pub(crate) const fn common_divisor(mut a: u128, mut b: u128) -> u128 {
        while a > 0 {
            (a, b) = (b % a, a);
        }
        b
    }

    pub(crate) fn plus(self, other: Self) -> Option<Self> {
        let ours = self.ticks.checked_mul(other.per_second)?;
        let theirs = other.ticks.checked_mul(self.per_second)?;
        // Both are below 2^63.
        Self::reduced(
            ours.checked_add(theirs)?,
            self.per_second * other.per_second,
        )
    }

    pub(crate) fn minus(self, other: Self) -> Option<Self> {
        let other = Self {
            ticks: other.ticks.checked_neg()?,
            ..other
        };
        self.plus(other)
    }

    /// How long it takes to play this much at a speed above zero.
    pub(crate) fn at_speed(self, rate: i32) -> Option<Self> {
        let ticks = self.ticks.checked_mul(Self::NORMAL.into())?;
        Self::reduced(ticks, self.per_second * i128::from(rate))
    }

    /// How much is played in this time at a speed above zero.
    pub(crate) fn of_speed(self, rate: i32) -> Option<Self> {
        let ticks = self.ticks.checked_mul(rate.into())?;
        Self::reduced(ticks, self.per_second * i128::from(Self::NORMAL))
    }

    /// In ticks of `clock`, rounded to the nearest, halves up.
    pub(crate) fn ticks_of(self, clock: Clock) -> Option<i64> {
        let scaled = self.ticks.checked_mul(clock.ticks_per_second().into())?;
        let rounded = scaled.checked_add(self.per_second / 2)?;
        i64::try_from(rounded.div_euclid(self.per_second)).ok()
    }

    /// In ticks of `clock`, rounded down.
    pub(crate) fn whole_ticks_of(self, clock: Clock) -> Option<i64> {
        let scaled = self.ticks.checked_mul(clock.ticks_per_second().into())?;
        i64::try_from(scaled.div_euclid(self.per_second)).ok()
    }

    /// Which samples at this rate are in the time that is asked for, from when until when, if the first of them plays at
    /// this one. It goes to the nearest sample. What has no end ends at [`u64::MAX`].
    pub(crate) fn samples_in(
        self,
        asked: Option<(Duration, Option<Duration>)>,
        rate: u32,
    ) -> Range<u64> {
        // What can't be counted is after everything else.
        let sample = |time: Duration| {
            let after = Self::of_duration(time)?.minus(self)?;
            let sample = after.ticks_of(Clock::per_second(rate))?;
            Some(u64::try_from(sample).unwrap_or(0))
        };
        let (from, to) = asked.unwrap_or_default();
        let from = sample(from).unwrap_or(u64::MAX);
        from..to.and_then(sample).unwrap_or(u64::MAX).max(from)
    }

    /// The slowest clock that counts both this and all that `clock` does, in ticks per second.
    pub(crate) fn common_clock(self, clock: i128) -> Option<i128> {
        let divisor = Self::common_divisor(clock.unsigned_abs(), self.per_second.unsigned_abs());
        clock.checked_mul(self.per_second / divisor.cast_signed())
    }

    /// How far apart they are.
    pub(crate) fn distance(self, other: Self) -> Option<Self> {
        self.max(other).minus(self.min(other))
    }

    /// As a length on a clock that counts it exactly, or to the nearest nanosecond if there is none. `None` if
    /// it is below zero or too long.
    pub(crate) fn span(self) -> Option<Span> {
        let (ticks, clock) = match u32::try_from(self.per_second) {
            Ok(rate) => (self.ticks, Clock::per_second(rate)),
            Err(_) => (
                self.ticks_of(Clock::NANOSECONDS)?.into(),
                Clock::NANOSECONDS,
            ),
        };
        Some(Span::new(u64::try_from(ticks).ok()?, clock))
    }

    /// To the nearest nanosecond, or zero if it is below that.
    pub(crate) fn duration(self) -> Duration {
        let nanoseconds = self.ticks_of(Clock::NANOSECONDS).unwrap_or(i64::MAX);
        Duration::from_nanos(u64::try_from(nanoseconds).unwrap_or(0))
    }
}

impl Ord for Exact {
    fn cmp(&self, other: &Self) -> Ordering {
        let whole = |time: &Self| time.ticks.div_euclid(time.per_second);
        let rest = |time: &Self| time.ticks.rem_euclid(time.per_second);
        let rests = (rest(self) * other.per_second).cmp(&(rest(other) * self.per_second));
        whole(self).cmp(&whole(other)).then(rests)
    }
}

impl PartialOrd for Exact {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
