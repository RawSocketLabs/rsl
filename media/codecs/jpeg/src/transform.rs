//! Takes blocks of 8x8 samples apart into waves, and puts them together again (the DCT, section A.3.3).

use core::array;
use core::ops::{Add, Shl, Shr};

/// A block of samples, or how much there is of each wave: rows from top to bottom, or from the slowest wave down to the
/// fastest. It has numbers of 32 bits, to leave room for fractions.
pub(crate) type Block<T = i32> = [[T; 8]; 8];

/// Halves of the cosines of 1 to 7 times pi/16, with [`FRACTION`] bits behind the point. The first one is not used.
const COSINES: [i32; 8] = [0, 8035, 7568, 6811, 5793, 4551, 3135, 1598];

/// How many bits of [`COSINES`] are behind the point.
const FRACTION: u32 = 14;

/// How many bits of the numbers between the two steps are behind the point. With more, they would not fit.
const BETWEEN: u32 = 5;

/// The same for the way back, where the numbers get larger.
const BETWEEN_BACK: u32 = 4;

/// How many bits of what comes out are behind the point.
pub(crate) const FINE: u32 = 4;

/// How much of each wave there is in a block of samples from -128 to 127, with [`FINE`] bits behind the point.
pub(crate) fn forward(samples: &Block) -> Block {
    let down = turned(&waves(samples, FRACTION - BETWEEN));
    turned(&waves(&down, FRACTION + BETWEEN - FINE))
}

/// The samples of a block that has this much of each wave (section A.3.3), rows first. They are from 0 to 255, and what
/// would be beyond that is cut off (section F.2.1.5).
///
/// Of what an encoder can have made of a block, nothing gets too large in between. In any other, the largest numbers are
/// cut off early.
pub(crate) fn inverse(waves: &[i16; 64]) -> [[u8; 8]; 8] {
    let rows = array::from_fn(|y| array::from_fn(|x| waves[8 * y + x]));
    let down = columns(&rows, FRACTION - BETWEEN_BACK);
    let down = down.map(|row| {
        row.map(|number| {
            let [.., high, low] = number.clamp(i16::MIN.into(), i16::MAX.into()).to_be_bytes();
            i16::from_be_bytes([high, low])
        })
    });
    let across = columns(&turned(&down), FRACTION + BETWEEN_BACK);
    // With `map` instead of loops, the compiler makes a function of it that it calls for every row.
    let mut samples = [[0; 8]; 8];
    for (to, row) in samples.iter_mut().zip(&turned(&across)) {
        for (to, sample) in to.iter_mut().zip(row) {
            [.., *to] = (sample + 128).clamp(0, 255).to_be_bytes();
        }
    }
    samples
}

/// Every sample that [`inverse`] gives for a block that only has the first wave.
pub(crate) fn flat(wave: i16) -> u8 {
    let round = |sum: i32, shift: u32| sum.add(1_i32.shl(shift - 1)).shr(shift);
    let down = round(COSINES[4] * i32::from(wave), FRACTION - BETWEEN_BACK);
    let down = down.clamp(i16::MIN.into(), i16::MAX.into());
    let sample = round(COSINES[4] * down, FRACTION + BETWEEN_BACK);
    let [.., sample] = (sample + 128).clamp(0, 255).to_be_bytes();
    sample
}

/// Puts the waves of each column together. `shift` bits are rounded off.
///
/// All factors are positive and multiplied with 16 bits, which processors can do for many numbers at once.
fn columns(waves: &Block<i16>, shift: u32) -> Block {
    let [_, one, two, three, four, five, six, seven] = COSINES;
    let mut output = [[0; 8]; 8];
    for x in 0..8 {
        let wave: [i32; 8] = array::from_fn(|v| waves[v][x].into());
        let round = 1_i32.shl(shift - 1);
        // The waves with an even number are the same from both ends, and the others change their sign.
        let (sum, difference) = (
            four * wave[0] + four * wave[4] + round,
            four * wave[0] - four * wave[4] + round,
        );
        let (outer, inner) = (two * wave[2] + six * wave[6], six * wave[2] - two * wave[6]);
        let same = [
            sum + outer,
            difference + inner,
            difference - inner,
            sum - outer,
        ];
        let other = [
            one * wave[1] + three * wave[3] + five * wave[5] + seven * wave[7],
            three * wave[1] - seven * wave[3] - one * wave[5] - five * wave[7],
            five * wave[1] - one * wave[3] + seven * wave[5] + three * wave[7],
            seven * wave[1] - five * wave[3] + three * wave[5] - one * wave[7],
        ];
        for y in 0..4 {
            output[y][x] = (same[y] + other[y]).shr(shift);
            output[7 - y][x] = (same[y] - other[y]).shr(shift);
        }
    }
    output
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
fn turned<T: Copy>(block: &Block<T>) -> Block<T> {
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

        #[test]
        fn one_wave_is_flat(wave: i16) {
            let mut block = [0; 64];
            block[0] = wave;
            prop_assert_eq!(inverse(&block), [[flat(wave); 8]; 8]);
        }

        #[test]
        fn any_block_can_be_put_together(waves in prop::array::uniform32(any::<[i16; 2]>())) {
            // Its sums may not get too large, which is an error in this build.
            inverse(waves.as_flattened().try_into().unwrap());
            let largest = waves.map(|pair| pair.map(|wave| if wave < 0 { i16::MIN } else { i16::MAX }));
            inverse(largest.as_flattened().try_into().unwrap());
        }
    }
}
