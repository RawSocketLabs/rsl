//! Finds factors that predict samples well (section 4.3 and appendix D of the RFC only say what to do with them).
//!
//! Only sums, products and quotients of `f64` are used. Those are the same on every machine, and so is what an encoder
//! makes of the same samples.

use alloc::vec::Vec;
use core::array;
use core::f64::consts;

use crate::predictor::Predictor;
use crate::subframe::Sample;

/// The highest order that the streamable subset allows up to 48 kHz (section 7).
pub(super) const MOST_ORDER: usize = 12;

/// What the samples of a block count for when their factors are looked for. Without less weight for those at its ends,
/// these would look like jumps.
#[derive(Clone, Debug)]
pub(super) struct Window(Vec<f64>);

/// How much samples are like those some places before them, for each number of places.
struct Likeness([f64; MOST_ORDER + 1]);

/// For each order, the best factors and what is left of the energy with them.
struct Solution {
    factors: [[f64; MOST_ORDER]; MOST_ORDER],
    left: [f64; MOST_ORDER],
}

impl Window {
    /// The one for blocks of `size` samples. It rises over the first quarter and falls over the last.
    pub(super) fn new(size: usize) -> Self {
        let mut weights = alloc::vec![1.0; size];
        let slope = size / 4;
        // The cosine of each multiple of an angle follows from the two before.
        #[expect(clippy::cast_precision_loss, reason = "a block is short")]
        let turn = cos(consts::PI / (slope + 1) as f64);
        let (mut before, mut now) = (turn, 1.0);
        for index in 0..slope {
            (before, now) = (now, 2.0 * turn * now - before);
            let weight = 0.5 - 0.5 * now;
            weights[index] = weight;
            weights[size - 1 - index] = weight;
        }
        Self(weights)
    }

    /// Finds the factors for these samples of `depth` bits. `None` if there is nothing to find.
    pub(super) fn predictor<T: Sample>(
        &self,
        samples: &[T],
        depth: u32,
        precision: u32,
        space: &mut Vec<f64>,
    ) -> Option<Predictor> {
        let solution = Likeness::of(samples, &self.0, space).solve()?;
        let order = solution.best_order(samples.len(), depth + precision);
        Predictor::rounded(&solution.factors[order - 1][..order], precision)
    }
}

impl Likeness {
    fn of<T: Sample>(samples: &[T], window: &[f64], space: &mut Vec<f64>) -> Self {
        // The zeros in front are for the first samples, which have none before them.
        space.clear();
        space.resize(MOST_ORDER, 0.0);
        #[expect(clippy::cast_precision_loss, reason = "they have 33 bits at most")]
        space.extend(
            samples
                .iter()
                .zip(window)
                .map(|(&sample, weight)| sample.into() as f64 * weight),
        );
        let mut sums = [0.0; MOST_ORDER + 1];
        for part in space.array_windows::<{ MOST_ORDER + 1 }>() {
            let last = part[MOST_ORDER];
            for (sum, before) in sums.iter_mut().zip(part) {
                *sum += last * before;
            }
        }
        sums.reverse();
        Self(sums)
    }

    /// Finds the best factors for every order by the method of Levinson and Durbin.
    fn solve(&self) -> Option<Solution> {
        let Self(likeness) = self;
        let mut left = likeness[0];
        if left <= 0.0 {
            return None;
        }
        let mut factors = [0.0; MOST_ORDER];
        let mut solution = Solution {
            factors: [[0.0; MOST_ORDER]; MOST_ORDER],
            left: [0.0; MOST_ORDER],
        };
        for order in 0..MOST_ORDER {
            let known: f64 = factors[..order]
                .iter()
                .zip(likeness[1..=order].iter().rev())
                .map(|(factor, likeness)| factor * likeness)
                .sum();
            // If nothing is left, more factors change nothing.
            let new = if left > 0.0 {
                (likeness[order + 1] - known) / left
            } else {
                0.0
            };
            let shorter = factors;
            for index in 0..order {
                factors[index] = shorter[index] - new * shorter[order - 1 - index];
            }
            factors[order] = new;
            left = (left * (1.0 - new * new)).max(0.0);
            solution.factors[order] = factors;
            solution.left[order] = left;
        }
        Some(solution)
    }
}

impl Solution {
    /// The order that should take the fewest bits, if each sample stored and its factor take `each`.
    fn best_order(&self, samples: usize, each: u32) -> usize {
        #[expect(clippy::cast_precision_loss, reason = "a block is short")]
        let size = |order: usize| {
            // What is left is spread over all samples. Each half of a bit doubles it.
            let left = self.left[order - 1] / samples as f64;
            let bits = (0.5 * log2(left * 0.25)).max(0.0);
            bits * samples.saturating_sub(order) as f64 + (order as f64) * f64::from(each)
        };
        let orders: [_; MOST_ORDER] = array::from_fn(|index| (index + 1, size(index + 1)));
        orders
            .into_iter()
            .filter(|&(order, _)| order < samples)
            .min_by(|(_, one), (_, other)| one.total_cmp(other))
            .map_or(1, |(order, _)| order)
    }
}

/// The cosine of an angle from 0 to half a turn, as a sum of powers.
fn cos(angle: f64) -> f64 {
    // Close to 0 a few are enough. So the angle is cut into eight, and the cosine doubled three times.
    let square = (angle / 8.0) * (angle / 8.0);
    let mut term = 1.0;
    let mut sum = 1.0;
    for index in [1.0, 3.0, 5.0, 7.0, 9.0, 11.0] {
        term *= -square / (index * (index + 1.0));
        sum += term;
    }
    for _ in 0..3 {
        sum = 2.0 * sum * sum - 1.0;
    }
    sum
}

/// The logarithm of a number to the base of 2. Close enough to tell which order is best.
fn log2(number: f64) -> f64 {
    if number <= f64::MIN_POSITIVE {
        return f64::from(f64::MIN_EXP);
    }
    // A number is a power of 2 times one from 1 to 2.
    let bits = number.to_bits();
    let exponent = (bits >> 52) as i32 - 1023;
    let rest = f64::from_bits(bits & 0x000F_FFFF_FFFF_FFFF | 0x3FF0_0000_0000_0000);
    let part = (rest - 1.0) / (rest + 1.0);
    let square = part * part;
    let sum = part
        * (2.0
            + square
                * (2.0 / 3.0 + square * (2.0 / 5.0 + square * (2.0 / 7.0 + square * (2.0 / 9.0)))));
    f64::from(exponent) + sum * consts::LOG2_E
}
