//! The shape of a band as a number of pulses, all of the same height, among its values (RFC 6716 section 4.3.4).

use core::f64::consts::PI;
use core::ops::{BitOr, Shl};

use super::bands::{MOST_VALUES, Spread};
use super::tables::{COST_STARTS, COSTS};
use crate::math::{cos, double, float, normalise, sin, single};
use crate::range::{RangeDecoder, RangeEncoder};

/// What numbers of pulses cost in a band of some width.
#[derive(Clone, Copy, Debug)]
pub(super) struct Costs(&'static [u8]);

/// How many pulses there can be is given by a number from 0 on, as large numbers of pulses are not all of use.
type Choice = u8;

impl Costs {
    /// For a band of the frames that are 2.5 ms long, twice as wide for each `doubled`, or half if that is -1.
    pub(super) fn new(band: usize, doubled: i32) -> Self {
        let row = usize::try_from(doubled + 1).unwrap_or(0);
        let costs = &COSTS[COST_STARTS[row][band].into()..];
        Self(&costs[..=costs[0].into()])
    }

    /// With more bits than one codebook can spend, code two halves.
    pub(super) fn split(self, doubled: i32, bits: i32, width: usize) -> bool {
        doubled >= 0 && bits > self.of_most() + 11 && width > 2
    }

    /// Charge the nearest affordable codebook to the remaining budget.
    pub(super) fn take(self, bits: i32, left: &mut i32) -> Choice {
        let mut choice = self.nearest(bits);
        while choice > 0 && self.of(choice) > *left {
            choice -= 1;
        }
        *left -= self.of(choice);
        choice
    }

    /// What the most pulses cost.
    pub(super) fn of_most(self) -> i32 {
        self.of(self.0[0])
    }

    /// What this many cost.
    pub(super) fn of(self, choice: Choice) -> i32 {
        if choice == 0 {
            0
        } else {
            i32::from(self.0[usize::from(choice)]) + 1
        }
    }

    /// The number of pulses with the cost that is nearest to `bits`, and the lower one if two are.
    pub(super) fn nearest(self, bits: i32) -> Choice {
        let (mut low, mut high) = (0, self.0[0]);
        while high - low > 1 {
            let middle = u8::midpoint(low, high);
            if self.of(middle) >= bits {
                high = middle;
            } else {
                low = middle;
            }
        }
        if bits - self.of(low) <= self.of(high) - bits {
            low
        } else {
            high
        }
    }
}

/// How many pulses a choice stands for: all numbers up to 16, and then ever fewer of them.
pub(super) fn pulses(choice: Choice) -> usize {
    let choice = usize::from(choice);
    if choice < 8 {
        choice
    } else {
        (8 + choice % 8).shl(choice / 8 - 1)
    }
}

/// Choose a point on the pulse pyramid by normalized correlation, then
/// send its index (RFC 6716 sections 5.3.8.1 and 5.3.8.2).
pub(super) fn write(range: &mut RangeEncoder, values: &[f32], pulses: usize) {
    let mut heights = [0_i32; MOST_VALUES];
    let heights = &mut heights[..values.len()];
    let mut dot = 0.0;
    let mut square = 0.0;

    // In every codebook at least one of the two dimensions (number of
    // values, number of pulses) is small. Searching one pulse at a time
    // also works when a whole band is zero.
    for _ in 0..pulses {
        let mut best = 0;
        let mut numerator = -1.0;
        let mut denominator = 1.0;
        for (i, (&value, &height)) in values.iter().zip(&*heights).enumerate() {
            let next = dot + value.abs();
            let energy = square + float(2 * height + 1);
            if next * next * denominator > numerator * energy {
                numerator = next * next;
                denominator = energy;
                best = i;
            }
        }
        dot += values[best].abs();
        square = denominator;
        heights[best] += 1;
    }
    for (height, &value) in heights.iter_mut().zip(values) {
        if value < 0.0 {
            *height = -*height;
        }
    }
    write_heights(range, heights, pulses);
}

/// Walk the same intervals as [`read_heights`], adding their starting
/// positions instead of subtracting them from the transmitted number.
fn write_heights(range: &mut RangeEncoder, heights: &[i32], pulses: usize) {
    let count = heights.len();
    let mut number = 0;
    let mut left = pulses;
    for (&height, values) in heights.iter().zip((1..=count).rev()) {
        if height < 0 {
            number += ways(values, left + 1);
        }
        left -= height.unsigned_abs() as usize;
        number += ways(values, left);
    }
    debug_assert_eq!(left, 0);
    range.number(number, ways(count, pulses) + ways(count, pulses + 1));
}

/// Reads a shape with this many pulses into `values`, with a total energy of `gain` squared. Returns in which of
/// `blocks` equal parts there are any, with the first in the lowest bit.
pub(super) fn read(
    range: &mut RangeDecoder,
    values: &mut [f32],
    pulses: usize,
    blocks: usize,
    spread: Spread,
    gain: f32,
) -> u32 {
    let mut heights = [0; MOST_VALUES];
    let heights = &mut heights[..values.len()];
    read_heights(range, heights, pulses);
    for (value, &height) in values.iter_mut().zip(&*heights) {
        *value = float(height);
    }
    normalise(values, gain);
    rotate(values, pulses, blocks, spread);
    let parts = heights.chunks_exact(values.len() / blocks);
    parts.enumerate().fold(0, |hit, (block, part)| {
        let is_hit = part.iter().any(|&height| height != 0);
        hit.bitor(u32::from(is_hit).shl(block))
    })
}

/// How many ways there are to put fewer pulses than the second number into as many values as the first, if one of the
/// values can't have a negative one. In the reference decoder this is `U(N, K)`.
///
/// It is the same with the two swapped, and one of them is at most 14 whenever the ways that are needed can be counted
/// with 32 bits.
const WAYS: [[u32; MOST_VALUES + 1]; 15] = {
    let mut ways = [[0_u32; MOST_VALUES + 1]; 15];
    ways[0][0] = 1;
    let mut row = 1;
    while row < ways.len() {
        let mut column = 1;
        while column <= MOST_VALUES {
            let left = ways[row][column - 1];
            let above = ways[row - 1][column].saturating_add(ways[row - 1][column - 1]);
            ways[row][column] = left.saturating_add(above);
            column += 1;
        }
        row += 1;
    }
    ways
};

fn ways(values: usize, pulses: usize) -> u32 {
    WAYS[values.min(pulses)][values.max(pulses)]
}

/// Reads one number that stands for one of all ways to place the pulses (section 4.3.4.2).
fn read_heights(range: &mut RangeDecoder, heights: &mut [i32], pulses: usize) {
    let count = heights.len();
    let mut number = range.number(ways(count, pulses) + ways(count, pulses + 1));
    let mut left = pulses;
    for (height, values) in heights.iter_mut().zip((1..=count).rev()) {
        let negative = ways(values, left + 1);
        let is_negative = number >= negative;
        if is_negative {
            number -= negative;
        }
        *height = 0;
        while ways(values, left) > number {
            left -= 1;
            *height += 1;
        }
        number -= ways(values, left);
        if is_negative {
            *height = -*height;
        }
    }
}

/// Spreads few pulses over all values, so that they don't sound like single tones (section 4.3.4.3).
fn rotate(values: &mut [f32], pulses: usize, blocks: usize, spread: Spread) {
    let count = values.len();
    let Some(factor) = spread.factor().filter(|_| 2 * pulses < count) else {
        return;
    };
    let gain = double(count) / double(count + factor * pulses);
    let angle = PI / 2.0 * (gain * gain / 2.0);
    let (cosine, sine) = (single(cos(angle)), single(sin(angle)));
    // About the square root of the number of values in a block.
    let far = (count >= 8 * blocks).then(|| {
        let is_below = |far: &usize| (far * far + far) * blocks < count;
        1 + (1..count).take_while(is_below).count()
    });
    for block in values.chunks_exact_mut(count / blocks) {
        if let Some(far) = far {
            rotate_pairs(block, far, sine, cosine);
        }
        rotate_pairs(block, 1, cosine, sine);
    }
}

/// Turns each two values that are so far apart by the same angle, from the first to the last and back again.
fn rotate_pairs(values: &mut [f32], far: usize, cosine: f32, sine: f32) {
    let last = values.len() - far;
    let mut turn = |low: usize| {
        let (one, other) = (values[low], values[low + far]);
        values[low + far] = cosine * other + sine * one;
        values[low] = cosine * one - sine * other;
    };
    (0..last).for_each(&mut turn);
    (0..last.saturating_sub(far)).rev().for_each(turn);
}

#[cfg(test)]
mod tests {
    use super::super::tables::{BANDS, EDGES};
    use super::*;

    #[test]
    fn every_codebook_round_trips_signed_pulses() {
        for band in 0..BANDS {
            for doubled in -1..=3 {
                let width = EDGES[band + 1] - EDGES[band];
                let count = usize::from(width) << (doubled + 1) >> 1;
                if count < 2 {
                    continue;
                }
                let costs = Costs::new(band, doubled);
                for choice in 1..=costs.0[0] {
                    let k = pulses(choice);
                    let mut source = [0_i32; MOST_VALUES];
                    for i in 0..k {
                        let at = (i * 13 + k) % count;
                        source[at] += if at.is_multiple_of(2) { -1 } else { 1 };
                    }
                    let mut buf = [0; 6];
                    let mut enc = RangeEncoder::new(&mut buf);
                    let values = source.map(float);
                    write(&mut enc, &values[..count], k);
                    let state = enc.finish().unwrap();
                    let mut dec = RangeDecoder::new(&buf);
                    let mut got = [0_i32; MOST_VALUES];
                    read_heights(&mut dec, &mut got[..count], k);
                    assert_eq!(dec.state(), state);
                    assert_eq!(got, source, "{count} values with {k} pulses");
                }
            }
        }
    }

    /// The tables of costs and of ways are from different places, and have to agree: a number of pulses costs as many
    /// eighths of a bit as it takes to tell all ways to place them apart.
    #[test]
    fn costs_are_those_of_all_ways() {
        let mut most = 0;
        for band in 0..BANDS {
            for doubled in -1..=3 {
                let width = EDGES[band + 1] - EDGES[band];
                let count = usize::from(width) << (doubled + 1) >> 1;
                if count < 2 {
                    continue;
                }
                let costs = Costs::new(band, doubled);
                for choice in 1..=costs.0[0] {
                    let pulses = pulses(choice);
                    let ways = ways(count, pulses).checked_add(ways(count, pulses + 1));
                    let exact = 8.0 * libm::log2(ways.unwrap().into());
                    let cost = f64::from(costs.of(choice));
                    assert!(
                        (exact..exact + 2.0).contains(&cost),
                        "{pulses} in {count}: {cost}, not {exact}"
                    );
                    most = most.max(pulses);
                }
            }
        }
        assert_eq!(most, 128);
    }
}
