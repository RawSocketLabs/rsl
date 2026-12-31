//! Turns the values of a transform back into samples, or rather into what the prediction was off by (section 7.13).

use core::array;
use core::ops::{BitAnd, BitXor, Shl, Shr};

use crate::tile::canvas::{Area, Pixel};
use crate::tile::size::TransformSize;
use crate::tile::transform::{TransformKind, Wave};

/// The most samples that a transform has across or down.
const MOST_SIDE: usize = 64;

/// The most values that it has across or down, as those of higher frequencies are always 0.
const MOST_VALUES: usize = 32;

/// How many fractional bits the factors have.
const FACTOR_BITS: u32 = 12;

/// The cosines of the first quarter of a turn, in steps of a 256th (`Cos128_Lookup`).
pub(super) const COSINES: [i32; 65] = [
    4096, 4095, 4091, 4085, 4076, 4065, 4052, 4036, 4017, 3996, 3973, 3948, 3920, 3889, 3857, 3822,
    3784, 3745, 3703, 3659, 3612, 3564, 3513, 3461, 3406, 3349, 3290, 3229, 3166, 3102, 3035, 2967,
    2896, 2824, 2751, 2675, 2598, 2520, 2440, 2359, 2276, 2191, 2106, 2019, 1931, 1842, 1751, 1660,
    1567, 1474, 1380, 1285, 1189, 1092, 995, 897, 799, 700, 601, 501, 401, 301, 201, 101, 0,
];

/// The sines of 1 to 4 ninths of half a turn, times the square root of 8/9 (`SINPI_1_9` to `SINPI_4_9`).
const NINTHS: [i32; 4] = [1321, 2482, 3344, 3803];

/// The part of the square root of 2 above 1, which transforms of 4 samples that leave them as they are multiply with.
/// Without the whole part, products of the largest values of 12-bit samples have 32 bits.
const ROOT: i32 = 5793 - 4096;

/// Half of the square root of 2, by which the values of a transform are scaled whose sides differ by a factor of 2.
const HALF_ROOT: i32 = 2896;

/// Rounds a number that has `bits` more fractional bits than wanted (`Round2`).
fn rounded(value: i32, bits: u32) -> i32 {
    // An ADST4 sum may have no room for adding half before shifting.
    let half = 1_i32.shl(bits).shr(1_u32);
    value.shr(bits) + i32::from(value.bitand(half) != 0)
}

/// `value` times a factor.
fn scaled(value: i32, factor: i32) -> i32 {
    rounded(value.wrapping_mul(factor), FACTOR_BITS)
}

/// The numbers in reverse order of their bits, as far as `bits` (`brev`).
const fn reversed(bits: u32, number: usize) -> usize {
    number.reverse_bits() >> (usize::BITS - bits)
}

/// Several rows or columns that are transformed at once: `at[2][1]` is the third value of the second one.
struct Lines<const L: usize> {
    at: [[i32; L]; MOST_SIDE],

    /// The largest number that sums can have. Any larger one becomes this one (`r`).
    most: i32,
}

impl<const L: usize> Lines<L> {
    /// Lines of zeros, whose sums have `bits` bits with their sign.
    fn new(bits: u32) -> Self {
        Self {
            at: [[0; L]; MOST_SIDE],
            most: 1_i32.shl(bits - 1) - 1,
        }
    }

    /// Turns the point (a, b) by an angle in 256ths of a full turn, up to half a turn (`B` with a flip of 0).
    fn turn(&mut self, a: usize, b: usize, angle: usize) {
        let cosine = if angle <= 64 {
            COSINES[angle]
        } else {
            -COSINES[128 - angle]
        };
        let sine = COSINES[angle.abs_diff(64)];
        let (first, second) = (self.at[a], self.at[b]);

        // Section 7.13.2.1 bounds the rounded result to at most 20 signed bits. The sum can be
        // 2048 below i32::MIN, but adding the rounding bias brings it back into range. Keep the
        // low 32 bits through that addition and only then shift with the sign.
        let rotate = |sum: i32| sum.wrapping_add(1 << (FACTOR_BITS - 1)).shr(FACTOR_BITS);
        self.at[a] = array::from_fn(|lane| {
            let whole = first[lane].wrapping_mul(cosine);
            rotate(whole.wrapping_sub(second[lane].wrapping_mul(sine)))
        });
        self.at[b] = array::from_fn(|lane| {
            let whole = first[lane].wrapping_mul(sine);
            rotate(whole.wrapping_add(second[lane].wrapping_mul(cosine)))
        });
    }

    /// The same, and then swaps the two (`B` with a flip of 1).
    fn turn_and_swap(&mut self, a: usize, b: usize, angle: usize) {
        self.turn(a, b, angle);
        self.at.swap(a, b);
    }

    /// Makes `a` the sum of both and `b` the difference (`H`).
    fn add(&mut self, a: usize, b: usize) {
        let (most, least) = (self.most, -self.most - 1);
        let (first, second) = (self.at[a], self.at[b]);
        self.at[a] = array::from_fn(|lane| {
            let sum = first[lane].wrapping_add(second[lane]);
            sum.clamp(least, most)
        });
        self.at[b] = array::from_fn(|lane| {
            let difference = first[lane].wrapping_sub(second[lane]);
            difference.clamp(least, most)
        });
    }

    /// The same with `a` and `b` swapped if a number is odd.
    fn add_by(&mut self, a: usize, b: usize, number: usize) {
        if number.is_multiple_of(2) {
            self.add(a, b);
        } else {
            self.add(b, a);
        }
    }

    /// Moves the values of a line of length `length` to other places, each from the one that `from` gives.
    fn permute(&mut self, length: usize, from: impl Fn(usize) -> usize) {
        let old = self.at;
        for (place, value) in self.at.iter_mut().enumerate().take(length) {
            *value = old[from(place)];
        }
    }

    /// Takes the values as parts of cosine waves (section 7.13.2.3). `log` is the length as a power of 2. The numbers are
    /// those of the steps in the standard.
    #[expect(clippy::too_many_lines, reason = "it is one list of numbered steps")]
    fn undo_cosines(&mut self, log: u32) {
        // 1
        self.permute(1_usize.shl(log), |place| reversed(log, place));
        if log == 6 {
            // 2
            for i in 0..16 {
                self.turn(32 + i, 63 - i, 63 - 4 * reversed(4, i));
            }
        }
        if log >= 5 {
            // 3
            for i in 0..8 {
                self.turn(16 + i, 31 - i, 6 + 8 * reversed(3, 7 - i));
            }
        }
        if log == 6 {
            // 4
            for i in 0..16 {
                self.add_by(32 + 2 * i, 33 + 2 * i, i);
            }
        }
        if log >= 4 {
            // 5
            for i in 0..4 {
                self.turn(8 + i, 15 - i, 12 + 16 * reversed(2, 3 - i));
            }
        }
        if log >= 5 {
            // 6
            for i in 0..8 {
                self.add_by(16 + 2 * i, 17 + 2 * i, i);
            }
        }
        if log == 6 {
            // 7
            for i in 0..4 {
                for j in 0..2 {
                    let angle = 60 - 16 * reversed(2, i) + 64 * j;
                    self.turn_and_swap(62 - 4 * i - j, 33 + 4 * i + j, angle);
                }
            }
        }
        if log >= 3 {
            // 8
            for i in 0..2 {
                self.turn(4 + i, 7 - i, 56 - 32 * i);
            }
        }
        if log >= 4 {
            // 9
            for i in 0..4 {
                self.add_by(8 + 2 * i, 9 + 2 * i, i);
            }
        }
        if log >= 5 {
            // 10
            for i in 0..2 {
                for j in 0..2 {
                    let angle = 24 + 64 * j + 32 * (1 - i);
                    self.turn_and_swap(30 - 4 * i - j, 17 + 4 * i + j, angle);
                }
            }
        }
        if log == 6 {
            // 11
            for i in 0..8 {
                for j in 0..2 {
                    self.add_by(32 + 4 * i + j, 35 + 4 * i - j, i);
                }
            }
        }

        // 12
        self.turn_and_swap(0, 1, 32);
        self.turn(2, 3, 48);
        if log >= 3 {
            // 13
            for i in 0..2 {
                self.add_by(4 + 2 * i, 5 + 2 * i, i);
            }
        }
        if log >= 4 {
            // 14
            for i in 0..2 {
                self.turn_and_swap(14 - i, 9 + i, 48 + 64 * i);
            }
        }
        if log >= 5 {
            // 15
            for i in 0..4 {
                for j in 0..2 {
                    self.add_by(16 + 4 * i + j, 19 + 4 * i - j, i);
                }
            }
        }
        if log == 6 {
            // 16
            for i in 0..2 {
                for j in 0..4 {
                    let angle = 56 - 32 * i + 64 * (j / 2);
                    self.turn_and_swap(61 - 8 * i - j, 34 + 8 * i + j, angle);
                }
            }
        }

        // 17
        for i in 0..2 {
            self.add(i, 3 - i);
        }
        if log >= 3 {
            // 18
            self.turn_and_swap(6, 5, 32);
        }
        if log >= 4 {
            // 19
            for i in 0..2 {
                for j in 0..2 {
                    self.add_by(8 + 4 * i + j, 11 + 4 * i - j, i);
                }
            }
        }
        if log >= 5 {
            // 20
            for i in 0..4 {
                self.turn_and_swap(29 - i, 18 + i, 48 + 64 * (i / 2));
            }
        }
        if log == 6 {
            // 21
            for i in 0..4 {
                for j in 0..4 {
                    self.add_by(32 + 8 * i + j, 39 + 8 * i - j, i);
                }
            }
        }
        if log >= 3 {
            // 22
            for i in 0..4 {
                self.add(i, 7 - i);
            }
        }
        if log >= 4 {
            // 23
            for i in 0..2 {
                self.turn_and_swap(13 - i, 10 + i, 32);
            }
        }
        if log >= 5 {
            // 24
            for i in 0..2 {
                for j in 0..4 {
                    self.add_by(16 + 8 * i + j, 23 + 8 * i - j, i);
                }
            }
        }
        if log == 6 {
            // 25
            for i in 0..8 {
                let angle = if i < 4 { 48 } else { 112 };
                self.turn_and_swap(59 - i, 36 + i, angle);
            }
        }
        if log >= 4 {
            // 26
            for i in 0..8 {
                self.add(i, 15 - i);
            }
        }
        if log >= 5 {
            // 27
            for i in 0..4 {
                self.turn_and_swap(27 - i, 20 + i, 32);
            }
        }
        if log == 6 {
            // 28
            for i in 0..8 {
                self.add(32 + i, 47 - i);
                self.add(63 - i, 48 + i);
            }
        }
        if log >= 5 {
            // 29
            for i in 0..16 {
                self.add(i, 31 - i);
            }
        }
        if log == 6 {
            // 30
            for i in 0..8 {
                self.turn_and_swap(55 - i, 40 + i, 32);
            }

            // 31
            for i in 0..32 {
                self.add(i, 63 - i);
            }
        }
    }

    /// Takes 4 values as parts of sine waves (section 7.13.2.6).
    fn undo_4_sines(&mut self) {
        let [one, two, three, four] = NINTHS;
        for lane in 0..L {
            let [a, b, c, d] = array::from_fn(|place| self.at[place][lane]);
            let times = |value: i32, factor: i32| value.wrapping_mul(factor);
            let first = times(a, one)
                .wrapping_add(times(c, four))
                .wrapping_add(times(d, two));
            let second = times(a, two)
                .wrapping_sub(times(c, one))
                .wrapping_sub(times(d, four));
            let third = times(a.wrapping_sub(c).wrapping_add(d), three);
            let middle = times(b, three);
            let all = [
                first.wrapping_add(middle),
                second.wrapping_add(middle),
                third,
                first.wrapping_add(second).wrapping_sub(middle),
            ];
            for (place, value) in all.into_iter().enumerate() {
                self.at[place][lane] = rounded(value, FACTOR_BITS);
            }
        }
    }

    /// Puts 8 or 16 values in the order in which their sines are undone (section 7.13.2.4).
    fn sort_for_sines(&mut self, length: usize) {
        self.permute(length, |place| {
            if place.is_multiple_of(2) {
                length - place - 1
            } else {
                place - 1
            }
        });
    }

    /// Puts the results in their order, and changes the signs of every second one (section 7.13.2.5).
    fn sort_after_sines(&mut self, log: u32) {
        self.permute(1_usize.shl(log), |place| {
            // Each bit but the highest differs from the next higher one of the place, and then their order is reversed.
            reversed(log, place.bitxor(place.shr(1_u32)))
        });
        for value in self.at.iter_mut().take(1_usize.shl(log)).skip(1).step_by(2) {
            *value = value.map(i32::wrapping_neg);
        }
    }

    /// Takes 8 values as parts of sine waves (section 7.13.2.7).
    fn undo_8_sines(&mut self) {
        self.sort_for_sines(8);
        for i in 0..4 {
            self.turn_and_swap(2 * i, 2 * i + 1, 60 - 16 * i);
        }
        for i in 0..4 {
            self.add(i, 4 + i);
        }
        for i in 0..2 {
            self.turn_and_swap(4 + 3 * i, 5 + i, 48 - 32 * i);
        }
        for i in 0..2 {
            for j in 0..2 {
                self.add(4 * j + i, 2 + 4 * j + i);
            }
        }
        for i in 0..2 {
            self.turn_and_swap(2 + 4 * i, 3 + 4 * i, 32);
        }
        self.sort_after_sines(3);
    }

    /// Takes 16 values as parts of sine waves (section 7.13.2.8).
    fn undo_16_sines(&mut self) {
        self.sort_for_sines(16);
        for i in 0..8 {
            self.turn_and_swap(2 * i, 2 * i + 1, 62 - 8 * i);
        }
        for i in 0..8 {
            self.add(i, 8 + i);
        }
        for i in 0..2 {
            self.turn_and_swap(8 + 2 * i, 9 + 2 * i, 56 - 32 * i);
            self.turn_and_swap(13 + 2 * i, 12 + 2 * i, 8 + 32 * i);
        }
        for i in 0..4 {
            for j in 0..2 {
                self.add(8 * j + i, 4 + 8 * j + i);
            }
        }
        for i in 0..2 {
            for j in 0..2 {
                self.turn_and_swap(4 + 8 * j + 3 * i, 5 + 8 * j + i, 48 - 32 * i);
            }
        }
        for i in 0..2 {
            for j in 0..4 {
                self.add(4 * j + i, 2 + 4 * j + i);
            }
        }
        for i in 0..4 {
            self.turn_and_swap(2 + 4 * i, 3 + 4 * i, 32);
        }
        self.sort_after_sines(4);
    }

    /// Multiplies the values with a factor that makes them as large as the results of the others (section 7.13.2.15).
    fn undo_nothing(&mut self, log: u32) {
        for line in self.at.iter_mut().take(1_usize.shl(log)) {
            *line = line.map(|value| match log {
                2 => value.wrapping_add(scaled(value, ROOT)),
                3 => value.wrapping_mul(2),
                4 => value.wrapping_mul(2).wrapping_add(scaled(value, 2 * ROOT)),
                _ => value.wrapping_mul(4),
            });
        }
    }

    /// Undoes one direction of a transform. `log` is its length as a power of 2.
    fn undo(&mut self, wave: Wave, log: u32) {
        match (wave, log) {
            (Wave::Cosine, _) => self.undo_cosines(log),
            (Wave::Identity, _) => self.undo_nothing(log),
            (_, 2) => self.undo_4_sines(),
            (_, 3) => self.undo_8_sines(),
            _ => self.undo_16_sines(),
        }
    }

    /// Undoes the transform of 4 values that loses nothing (section 7.13.2.10).
    fn undo_lossless(&mut self, shift: u32) {
        for lane in 0..L {
            let [a, c, d, b] = array::from_fn(|place| self.at[place][lane].shr(shift));
            let a = a.wrapping_add(c);
            let d = d.wrapping_sub(b);
            let half = a.wrapping_sub(d).shr(1_u32);
            let b = half.wrapping_sub(b);
            let c = half.wrapping_sub(c);
            let all = [a.wrapping_sub(b), b, c, d.wrapping_add(c)];
            for (place, value) in all.into_iter().enumerate() {
                self.at[place][lane] = value;
            }
        }
    }
}

/// A transform whose values are known.
pub(super) struct Inverse<'a> {
    pub(super) size: TransformSize,

    /// What it does in each direction, or `None` for the one that loses nothing.
    pub(super) kind: Option<TransformKind>,

    /// The values row by row, up to 32 in each.
    pub(super) values: &'a [i32],

    /// How many rows have any that aren't 0.
    pub(super) rows: usize,
}

impl Inverse<'_> {
    /// Adds what the transform stands for to the prediction in `area`, which is as large as it.
    pub(super) fn add_to<S: Pixel>(&self, area: &mut Area<'_, S>) {
        let (across, down) = self.size.logs();
        match (across, down) {
            (0, 0) => self.add::<S, 4, 4>(area),
            (0, _) => self.add::<S, 4, 8>(area),
            (_, 0) => self.add::<S, 8, 4>(area),
            _ => self.add::<S, 8, 8>(area),
        }
    }

    /// The same, taking `ACROSS` columns and `DOWN` rows at a time.
    fn add<S: Pixel, const ACROSS: usize, const DOWN: usize>(&self, area: &mut Area<'_, S>) {
        let (across, down) = self.size.logs();
        let (across, down) = (u32::from(across) + 2, u32::from(down) + 2);
        let (width, height) = (1_usize.shl(across), 1_usize.shl(down));
        let mut between = [0; MOST_SIDE * MOST_VALUES];
        let mut lines = Lines::<DOWN>::new(area.bits + 8);
        let coded = width.min(MOST_VALUES);
        let is_flipped = self.is_flipped(|kind| kind.across);
        let is_oblong = across.abs_diff(down) == 1;
        let shift = self.row_shift();
        let bits = (area.bits + 6).max(16);
        let most = 1_i32.shl(bits - 1) - 1;
        for start in (0..self.rows).step_by(DOWN) {
            lines.at.fill([0; DOWN]);
            let rows = self.values[start * coded..].chunks_exact(coded);
            for (lane, row) in rows.take(DOWN).enumerate() {
                for (line, &value) in lines.at.iter_mut().zip(row) {
                    line[lane] = if is_oblong {
                        scaled(value, HALF_ROOT)
                    } else {
                        value
                    };
                }
            }
            match self.kind {
                Some(kind) => lines.undo(kind.across, across),
                None => lines.undo_lossless(2),
            }
            let rows = between[start * width..].chunks_exact_mut(width);
            for (lane, row) in rows.take(DOWN).enumerate() {
                for (column, value) in row.iter_mut().enumerate() {
                    let from = if is_flipped {
                        width - 1 - column
                    } else {
                        column
                    };
                    *value = rounded(lines.at[from][lane], shift).clamp(-most - 1, most);
                }
            }
        }

        let is_flipped = self.is_flipped(|kind| kind.down);
        let shift = if self.kind.is_some() { 4 } else { 0 };
        let most = area.most();
        for start in (0..width).step_by(ACROSS) {
            let mut lines = Lines::<ACROSS>::new(bits);
            let rows = between.chunks_exact(width).take(self.rows);
            for (line, row) in lines.at.iter_mut().zip(rows) {
                line.copy_from_slice(&row[start..start + ACROSS]);
            }
            match self.kind {
                Some(kind) => lines.undo(kind.down, down),
                None => lines.undo_lossless(0),
            }
            for (number, row) in area.rows().enumerate() {
                let from = if is_flipped {
                    height - 1 - number
                } else {
                    number
                };
                let more = lines.at[from].map(|value| rounded(value, shift));
                for (sample, more) in row[start..].iter_mut().zip(more) {
                    *sample = S::of(sample.value().wrapping_add(more).clamp(0, most));
                }
            }
        }
    }

    /// Whether the results are the other way around in one direction.
    fn is_flipped(&self, wave: impl Fn(TransformKind) -> Wave) -> bool {
        self.kind.map(wave) == Some(Wave::FlippedSine)
    }

    /// By how many bits the results of rows are made smaller (`Transform_Row_Shift`).
    fn row_shift(&self) -> u32 {
        let (across, down) = self.size.logs();
        match across + down {
            _ if self.kind.is_none() => 0,
            0 | 1 => 0,
            // The larger of two that are not squares lie between the squares.
            2 | 3 | 5 | 7 => 1,
            _ => 2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Lines;

    #[test]
    fn a_sine_sum_can_fill_all_32_bits_before_rounding() {
        // A row of a 12-bit DCT_ADST at qindex 1. Its first sum is 2_147_483_637.
        let mut lines = Lines::<1>::new(20);
        lines.at[1][0] = 22_420 * 13;
        lines.at[2][0] = 23_723 * 13;
        lines.undo_4_sines();
        assert_eq!(lines.at[0][0], 524_288);
    }

    #[test]
    fn a_negative_rotation_can_need_33_bits_until_it_is_rounded() {
        // Both lanes reach -2_147_485_696, exactly half a step below the smallest 20-bit result.
        let mut lines = Lines::<2>::new(20);
        lines.at[0] = [-113_248, -351_384];
        lines.at[1] = [520_620, -521_920];
        lines.turn(0, 1, 48);
        assert_eq!(lines.at[0], [-524_288, 347_736]);
        assert_eq!(lines.at[1], [94_551, -524_288]);
    }
}
