//! Clocks and lengths of time.

use core::num::NonZeroU32;
use core::time::Duration;

/// How many ticks of a clock make one second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock(NonZeroU32);

impl Clock {
    /// The clock of every Matroska track.
    pub const NANOSECONDS: Self = Self::per_second(1_000_000_000);

    /// A clock with `ticks` per second.
    ///
    /// # Panics
    /// If `ticks` is zero. Use `Clock::from` for a rate that comes from a file.
    #[must_use]
    pub const fn per_second(ticks: u32) -> Self {
        Self(NonZeroU32::new(ticks).expect("a clock ticks at least once a second"))
    }

    /// Ticks per second.
    #[must_use]
    pub const fn ticks_per_second(self) -> u32 {
        self.0.get()
    }

    /// `ticks` of this clock in ticks of `to`, rounded to the nearest, halves away from zero.
    /// `None` if the result does not fit.
    #[must_use]
    pub fn convert(self, ticks: i64, to: Self) -> Option<i64> {
        self.rescale(ticks.into(), to)
    }

    /// [`Clock::convert`] for any count that fits in 64 bits, signed or not.
    fn rescale(self, ticks: i128, to: Self) -> Option<i64> {
        let from = i128::from(self.0.get());
        let scaled = ticks * i128::from(to.0.get());
        let half = if scaled < 0 { -from / 2 } else { from / 2 };
        i64::try_from((scaled + half) / from).ok()
    }
}

impl From<NonZeroU32> for Clock {
    /// For a rate read from a file: check it with [`NonZeroU32::new`] first.
    fn from(ticks_per_second: NonZeroU32) -> Self {
        Self(ticks_per_second)
    }
}

/// A length of time and the clock it is counted in.
///
/// MP4 counts an edit's length in the movie's clock and everything else in the track's, so the
/// two cannot be added without converting one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// Length in ticks of `clock`.
    pub ticks: u64,

    /// What one tick is.
    pub clock: Clock,
}

impl Span {
    /// `ticks` of `clock`.
    #[must_use]
    pub const fn new(ticks: u64, clock: Clock) -> Self {
        Self { ticks, clock }
    }

    /// The length in ticks of `clock`, rounded to the nearest. `None` if it does not fit.
    #[must_use]
    pub fn ticks_of(self, clock: Clock) -> Option<i64> {
        self.clock.rescale(self.ticks.into(), clock)
    }

    /// The length to the nearest nanosecond. For showing it to people: many frame times are not whole
    /// nanoseconds, so one that has been rounded may fall before the frame it was read from.
    #[must_use]
    pub const fn to_duration(self) -> Duration {
        let rate = self.clock.0.get() as u64;
        let (seconds, rest) = (self.ticks / rate, self.ticks % rate);
        // `rest` is below 2^32, so this stays below 2^62. A second made by rounding is carried.
        let nanoseconds = (rest * 1_000_000_000 + rate / 2) / rate;
        Duration::from_secs(seconds).saturating_add(Duration::from_nanos(nanoseconds))
    }

    /// Both lengths together, exactly. The clock is the slowest that both count whole ticks of. `None` if
    /// that is over `u32::MAX` ticks a second, or if the sum does not fit.
    #[must_use]
    pub fn plus(self, other: Self) -> Option<Self> {
        let (ticks, other_ticks, clock) = self.in_common(other)?;
        Some(Self::new(ticks.checked_add(other_ticks)?, clock))
    }

    /// What is left of this length without `other`, exactly, on the same clock as [`plus`](Self::plus).
    /// `None` if there is no such clock, or if `other` is longer.
    #[must_use]
    pub fn minus(self, other: Self) -> Option<Self> {
        let (ticks, other_ticks, clock) = self.in_common(other)?;
        Some(Self::new(ticks.checked_sub(other_ticks)?, clock))
    }

    /// Both lengths in ticks of the slowest clock that both count whole ticks of.
    fn in_common(self, other: Self) -> Option<(u64, u64, Clock)> {
        let (ours, theirs) = (self.clock.0, other.clock.0);
        let mut divisor = (ours.get(), theirs.get());
        while divisor.1 != 0 {
            divisor = (divisor.1, divisor.0 % divisor.1);
        }
        let (scale, their_scale) = (theirs.get() / divisor.0, ours.get() / divisor.0);
        let clock = ours.checked_mul(NonZeroU32::new(scale)?)?;
        let ticks = self.ticks.checked_mul(scale.into())?;
        let their_ticks = other.ticks.checked_mul(their_scale.into())?;
        Some((ticks, their_ticks, clock.into()))
    }
}
