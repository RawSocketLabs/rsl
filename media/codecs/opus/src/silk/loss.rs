//! What is heard in place of a frame that is not there.
//!
//! RFC 6716 leaves this to the decoder. This is what libopus 1.6 does: the last frame goes on, and becomes quieter with
//! each one that is missing.

use core::ops::{BitAnd, Shl, Shr};

use super::MOST_SAMPLES;
use super::fixed::{inverse, limit, low_half, random, root, round, scale};
use super::frame::Frame;
use super::lsf::Filter;

/// How the last frame that was there goes on.
#[derive(Clone, Debug)]
pub(super) struct Continuation {
    /// What went into its filters, Q14. If it had 10 ms, the second half is from the one before it.
    source: [i32; MOST_SAMPLES],

    /// How many parts of 5 ms it had.
    parts: usize,

    /// The gain of its last part but one, Q16.
    early_gain: i32,

    /// How many samples before each one the sound is repeated from, Q8.
    lag: i32,

    /// How much of that is repeated, Q14.
    repeated: i32,

    /// How much of `source` is added, taken from random places, Q14.
    noise: i32,

    /// The filter of the end of the frame.
    filter: Filter,

    /// For the next random place.
    seed: i32,
}

/// How loud a sound is: the sum of all squares, without this many of its last bits.
#[derive(Clone, Copy, Debug)]
pub(super) struct Energy {
    sum: i32,
    shift: u32,
}

/// The longest lag, in parts of 5 ms times 5.
const MOST_LAG: usize = 18;

impl Continuation {
    pub(super) const fn new() -> Self {
        Self {
            source: [0; MOST_SAMPLES],
            parts: 0,
            early_gain: 0,
            lag: 0,
            repeated: 0,
            noise: 0,
            filter: Filter::OFF,
            seed: 0,
        }
    }

    /// Goes on from this frame instead. `source` is what goes into its filters, `filter` the last of them, and `gains`
    /// are those of its parts.
    pub(super) fn follow(&mut self, frame: &Frame, source: &[i32], filter: &Filter, gains: &[i32]) {
        self.source[..source.len()].copy_from_slice(source);
        self.parts = frame.parts;
        self.early_gain = gains[gains.len() - 2];
        self.filter = *filter;
        self.noise = 1 << 14;
        self.repeated = 0;
        let size = source.len() / frame.parts;
        let Some(pitch) = &frame.pitch else {
            self.lag = most_lag(size);
            return;
        };

        // Of the parts within one lag from the end, take that which repeats the most.
        let from_end = (0..frame.parts).rev().zip((0..).step_by(size));
        for (part, distance) in from_end {
            if distance >= pitch.lags[frame.parts - 1] {
                break;
            }
            let sum = pitch.filters[part].map(i32::from).iter().sum::<i32>() * 128;
            if sum > self.repeated {
                self.repeated = sum;
                self.lag = whole(pitch.lags[part]).shl(8_u32);
            }
        }
        self.repeated = Self::limited(self.repeated);
        let noise = (self.noise - self.repeated).max(3277);
        self.noise = (noise * i32::from(pitch.scale)).shr(14_u32);
    }

    /// Between 0.7 and 0.95, unless there is nothing at all.
    fn limited(repeated: i32) -> i32 {
        const MIN: i32 = 11469;
        const MAX: i32 = 15565;

        if repeated < MIN {
            // For the least there can be, this does not fit and turns negative. The same happens in libopus.
            let factor = low_half(MIN.shl(10_u32) / repeated.max(1));
            (repeated * i32::from(factor)).shr(10_u32)
        } else if repeated > MAX {
            (repeated * (MAX.shl(14_u32) / repeated)).shr(14_u32)
        } else {
            repeated
        }
    }

    /// How many samples before each one the sound is repeated from.
    pub(super) fn lag(&self) -> usize {
        round(self.lag, 8).unsigned_abs() as usize
    }

    /// How much noise there is, Q14.
    pub(super) const fn noise(&self) -> i32 {
        self.noise
    }

    /// Makes up `parts` parts of what goes into the filter, which comes with it. `history` is the sound of the last 20 ms, and
    /// `gain` the last one.
    pub(super) fn next(
        &mut self,
        history: &[i16],
        parts: usize,
        gain: i32,
        is_voiced: bool,
        is_first: bool,
    ) -> ([i32; MOST_SAMPLES], Filter) {
        /// How many samples of the source are used.
        const RANDOM: usize = 128;

        let start = history.len();
        let size = start / 4;
        let is_early = self.is_early_quieter(size, parts, gain);
        let end = (self.parts - usize::from(is_early)) * size;
        let mut source = [0; RANDOM];
        source.copy_from_slice(&self.source[end.saturating_sub(RANDOM)..][..RANDOM]);

        // What each part has of the one before it, Q15.
        let kept = if is_first { 32440 } else { 31130 };
        let mut kept_noise = match (is_voiced, is_first) {
            (true, true) => 31130,
            (true, false) => 26214,
            (false, true) => 32440,
            (false, false) => 29491,
        };
        self.filter.damp(64881);
        if is_first && !is_voiced {
            // The more the filter adds, the less there is to go into it.
            let inverse_gain = self.filter.inverse_gain().clamp(1 << 22, 1 << 27);
            kept_noise = scale(inverse_gain.shl(3_u32), kept_noise).shr(14_u32);
        }

        // What the filter did not expect, Q14 relative to the gain.
        let mut residual = [0; 2 * MOST_SAMPLES];
        let from = start - self.lag() - 2;
        let factor = inverse(gain, 46).min(i32::MAX / 2);
        let rest = self.filter.residual(&history[from - self.filter.order()..]);
        for (value, rest) in residual[from..start].iter_mut().zip(rest) {
            *value = scale(factor, rest.into());
        }

        for part in 0..parts {
            let lag = self.lag();
            for index in (start + part * size..).take(size) {
                self.seed = random(self.seed);
                let place = self.seed.shr(25_u32).bitand(127).unsigned_abs() as usize;
                let repeated = 2 + scale(residual[index - lag], self.repeated);
                let value = repeated.wrapping_add(scale(source[place], self.noise));
                residual[index] = value.shl(2_u32);
            }
            self.repeated = (self.repeated * kept).shr(15_u32);
            self.noise = (self.noise * kept_noise).shr(15_u32);
            self.lag = (self.lag + scale(self.lag, 655)).min(most_lag(size));
        }

        let mut values = [0; MOST_SAMPLES];
        let len = parts * size;
        values[..len].copy_from_slice(&residual[start..][..len]);
        (values, self.filter)
    }

    /// Whether the last part but one of a frame with this many parts is quieter than the last one.
    fn is_early_quieter(&self, size: usize, parts: usize, gain: i32) -> bool {
        let energy = |part: usize, gain: i32| {
            let mut sound = [0; MOST_SAMPLES / 4];
            let source = &self.source[part * size..][..size];
            for (sound, value) in sound.iter_mut().zip(source) {
                *sound = limit(scale(*value, gain.shr(6_u32)).shr(8_u32));
            }
            Energy::of(&sound[..size])
        };
        let early = energy(parts - 2, self.early_gain);
        let late = energy(parts - 1, gain);
        early.sum.shr(late.shift) < late.sum.shr(early.shift)
    }
}

impl Energy {
    pub(super) fn of(sound: &[i16]) -> Self {
        let sum = |start: u32, shift: u32| {
            let (pairs, _) = sound.as_chunks();
            pairs.iter().fold(start, |sum, pair: &[i16; 2]| {
                let [one, other] = pair.map(|sample| u32::from(sample.unsigned_abs()));
                sum + (one * one + other * other).shr(shift)
            })
        };
        // With so few bits it fits for sure. From that follows how many there is room for, if two are to be left.
        let len = u32::try_from(sound.len()).unwrap_or(u32::MAX);
        let most = len.ilog2();
        let shift = (most + 3).saturating_sub(sum(len, most).leading_zeros());
        Self {
            sum: sum(0, shift).cast_signed(),
            shift,
        }
    }

    /// Lets the sound that comes after one this loud become louder over up to 5 ms, if it starts louder.
    pub(super) fn fade_in(self, sound: &mut [i16]) {
        const ONE: i32 = 1 << 16;

        let new = Self::of(sound);
        let shift = self.shift.max(new.shift);
        let old = self.sum.shr(shift - self.shift);
        let new = new.sum.shr(shift - new.shift);
        if new <= old {
            return;
        }
        let room = old.leading_zeros() - 1;
        let ratio = old.shl(room) / new.shr(24_u32.saturating_sub(room)).max(1);
        let mut gain = root(ratio).shl(4_u32);
        let step = (ONE - gain) / whole(sound.len()) * 4;
        for sample in sound {
            // The root is not exact, so this can be a little louder than before. In libopus, a sample that is as loud as
            // can be then changes its sign, which is a click.
            *sample = limit(scale(gain, (*sample).into()));
            gain += step;
            if gain > ONE {
                break;
            }
        }
    }
}

/// The longest lag if 5 ms have this many samples, Q8.
fn most_lag(size: usize) -> i32 {
    whole(size * MOST_LAG / 5).shl(8_u32)
}

/// A small size.
fn whole(size: usize) -> i32 {
    i32::try_from(size).unwrap_or(i32::MAX)
}
