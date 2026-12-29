//! Takes blocks of 8x8 samples apart into waves (the DCT, section A.3.3).

use core::array;
use core::ops::{Add, Shl, Shr};

/// A block of samples, or how much there is of each wave: rows from top to bottom, or from the slowest wave down to the
/// fastest. It has numbers of 32 bits, to leave room for fractions.
pub(crate) type Block = [[i32; 8]; 8];

/// Halves of the cosines of 1 to 7 times pi/16, with [`FRACTION`] bits behind the point. The first one is not used.
const COSINES: [i32; 8] = [0, 8035, 7568, 6811, 5793, 4551, 3135, 1598];

/// How many bits of [`COSINES`] are behind the point.
const FRACTION: u32 = 14;

/// How many bits of the numbers between the two steps are behind the point. With more, they would not fit.
const BETWEEN: u32 = 5;

/// How many bits of what comes out are behind the point.
pub(crate) const FINE: u32 = 4;

/// How much of each wave there is in a block of samples from -128 to 127, with [`FINE`] bits behind the point.
pub(crate) fn forward(samples: &Block) -> Block {
    let down = turned(&waves(samples, FRACTION - BETWEEN));
    turned(&waves(&down, FRACTION + BETWEEN - FINE))
}

/// Does it for each column on its own. `shift` bits are rounded off.
fn waves(rows: &Block, shift: u32) -> Block {
    let [_, one, two, three, four, five, six, seven] = COSINES;
    let mut output = [[0; 8]; 8];
    for x in 0..8 {
        // The waves with an even number are the same from both ends, and the others change their sign.
        let same: [i32; 4] = array::from_fn(|y| rows[y][x] + rows[7 - y][x]);
        let other: [i32; 4] = array::from_fn(|y| rows[y][x] - rows[7 - y][x]);
        let sum = |factors: [i32; 4], numbers: &[i32; 4]| -> i32 {
            factors.iter().zip(numbers).map(|(a, b)| a * b).sum()
        };
        let sums = [
            sum([four, four, four, four], &same),
            sum([one, three, five, seven], &other),
            sum([two, six, -six, -two], &same),
            sum([three, -seven, -one, -five], &other),
            sum([four, -four, -four, four], &same),
            sum([five, -one, seven, three], &other),
            sum([six, -two, two, -six], &same),
            sum([seven, -five, three, -one], &other),
        ];
        for (row, sum) in output.iter_mut().zip(sums) {
            row[x] = sum.add(1_i32.shl(shift - 1)).shr(shift);
        }
    }
    output
}

/// A block with rows for columns.
fn turned(block: &Block) -> Block {
    array::from_fn(|y| array::from_fn(|x| block[x][y]))
}

#[cfg(test)]
mod tests {
    extern crate std;

    use core::f64::consts::{FRAC_1_SQRT_2, PI};

    use proptest::prelude::*;

    use super::*;

    /// The equation of section A.3.3.
    fn ideal(samples: &Block, v: usize, u: usize) -> f64 {
        let scale = |wave: usize| if wave == 0 { FRAC_1_SQRT_2 } else { 1.0 };
        let cosine = |place: usize, wave: usize| {
            let angle = f64::from(u32::try_from((2 * place + 1) * wave).unwrap());
            (angle * PI / 16.0).cos()
        };
        let mut sum = 0.0;
        for (y, row) in samples.iter().enumerate() {
            for (x, &sample) in row.iter().enumerate() {
                sum += f64::from(sample) * cosine(x, u) * cosine(y, v);
            }
        }
        sum * scale(u) * scale(v) / 4.0
    }

    #[test]
    fn the_cosines_are_right() {
        for (index, &cosine) in COSINES.iter().enumerate().skip(1) {
            let angle = f64::from(u32::try_from(index).unwrap()) * PI / 16.0;
            let exact = angle.cos() / 2.0 * f64::from(1_u32.shl(FRACTION));
            assert!((exact - f64::from(cosine)).abs() <= 0.5, "{index}");
        }
    }

    proptest! {
        #[test]
        fn waves_are_those_of_the_equation(
            samples: [[i8; 8]; 8],
            // Blocks with only the largest and smallest numbers have the largest sums.
            is_extreme: bool,
        ) {
            let samples = samples.map(|row| {
                row.map(|sample| match (is_extreme, sample < 0) {
                    (false, _) => sample.into(),
                    (true, true) => -128,
                    (true, false) => 127,
                })
            });
            let waves = forward(&samples);
            for (v, row) in waves.iter().enumerate() {
                for (u, &wave) in row.iter().enumerate() {
                    let wave = f64::from(wave) / f64::from(1_u32.shl(FINE));
                    let ideal = ideal(&samples, v, u);
                    // Half of the last bit, and what rounding the cosines and in between adds. That is 0.21 at the very
                    // worst, and 0.125 is the most that 6 million random blocks had.
                    prop_assert!((wave - ideal).abs() < 0.13, "{v} {u}: {wave} for {ideal}");
                }
            }
        }
    }
}
