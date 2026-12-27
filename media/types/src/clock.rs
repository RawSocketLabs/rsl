//! Clocks and lengths of time.

use core::num::NonZeroU32;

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
}
