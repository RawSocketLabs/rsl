//! Self-guided restoration (sections 7.17.2 and 7.17.3).

use core::ops::{Shl, Shr};

use super::restore::{Part, RUN};
use crate::tile::Pixel;
use crate::tile::tables::STRENGTHS;

/// One pass fits a line to each neighborhood, then combines the lines around each sample.
struct BoxFilter<const SIDE: usize> {
    /// The multiplier for the variance (`s`), or zero for an absent pass.
    scale: i64,

    /// Slope and intercept (`A` and `B`) for three rows, including one more sample at each end.
    rows: [[(i32, i32); RUN + 2]; 3],
}

impl<const SIDE: usize> BoxFilter<SIDE> {
    /// Number of samples in the box.
    const COUNT: i32 = if SIDE == 5 { 25 } else { 9 };

    fn new(strength: i32) -> Self {
        let divisor = Self::COUNT * Self::COUNT * strength;
        let scale = (1_048_576 + divisor / 2).checked_div(divisor).unwrap_or(0);
        Self {
            scale: i64::from(scale),
            rows: [[(0, 0); RUN + 2]; 3],
        }
    }

    /// Finds a line from the sum of a box and the sum of its squares. Only the variance is taken down to 8 bits.
    fn line(scale: i64, extra: u32, sum: i32, squares: i32) -> (i32, i32) {
        let round = |value: i32, bits: u32| (value + 1_i32.shl(bits) / 2).shr(bits);
        let d = round(sum, extra);
        let variance = (round(squares, 2 * extra) * Self::COUNT - d * d).max(0);
        let z = (i64::from(variance) * scale + 524_288).shr(20_u32);
        let a = match i32::try_from(z).unwrap_or(255) {
            0 => 1,
            255.. => 256,
            z => (256 * z + z / 2) / (z + 1),
        };
        let reciprocal = (4096 + Self::COUNT / 2) / Self::COUNT;
        let b = i64::from((256 - a) * sum) * i64::from(reciprocal);
        (a, i32::try_from((b + 2048).shr(12_u32)).unwrap_or_default())
    }

    /// Adds one row of lines, sliding the box a column at a time. Row zero is above the part being filtered.
    fn add<S: Pixel>(&mut self, part: &Part<'_, S>, row: usize) {
        if self.scale == 0 || (SIDE == 5 && row % 2 == 1) {
            return;
        }
        let border = 2 - SIDE / 2;
        let source = &part.source[(row + border) * part.across + border..];
        let mut columns = [(0, 0); RUN + 6];
        let columns = &mut columns[..=part.width + SIDE];
        for samples in source.chunks(part.across).take(SIDE) {
            for ((sum, squares), sample) in columns.iter_mut().zip(samples) {
                let value = sample.value();
                *sum += value;
                *squares += value * value;
            }
        }
        let (mut sum, mut squares) = (0, 0);
        for &(value, square) in &columns[..SIDE - 1] {
            sum += value;
            squares += square;
        }
        for (line, window) in self.rows[row % 3].iter_mut().zip(columns.windows(SIDE)) {
            sum += window[SIDE - 1].0;
            squares += window[SIDE - 1].1;
            *line = Self::line(self.scale, part.bits - 8, sum, squares);
            sum -= window[0].0;
            squares -= window[0].1;
        }
    }

    /// Filtered sample with four fractional bits. Only odd rows of the first pass have weight.
    fn filtered(&self, x: usize, y: usize, sample: i32) -> i32 {
        if self.scale == 0 {
            return sample * 16;
        }
        let row = |index: usize, side, center| {
            let values = &self.rows[index % 3][x..];
            let at = |(a, b): (i32, i32)| a * sample + b;
            side * (at(values[0]) + at(values[2])) + center * at(values[1])
        };
        let value = if SIDE == 3 {
            row(y, 3, 4) + row(y + 1, 4, 4) + row(y + 2, 3, 4)
        } else if y.is_multiple_of(2) {
            row(y, 5, 6) + row(y + 2, 5, 6)
        } else {
            2 * row(y + 1, 5, 6)
        };
        (value + 256).shr(9_u32)
    }
}

impl<S: Pixel> Part<'_, S> {
    /// Combines the two passes and the original picture. The three weights add up to 128.
    pub(super) fn guided(&mut self, set: u8, weights: [i8; 2]) {
        let [wide, narrow] = STRENGTHS[usize::from(set)];
        let mut first = BoxFilter::<5>::new(wide);
        let mut second = BoxFilter::<3>::new(narrow);
        let [large, original] = weights.map(i32::from);
        let small = 128 - large - original;
        let most = 1_i32.shl(self.bits) - 1;
        for row in 0..self.height + 2 {
            first.add(self, row);
            second.add(self, row);
            if row < 2 {
                continue;
            }
            let y = row - 2;
            let from = &self.source[(y + 3) * self.across + 3..];
            let to = &mut self.output[y * self.stride..][..self.width];
            for (x, dest) in to.iter_mut().enumerate() {
                let sample = from[x].value();
                let value = original * sample * 16
                    + large * first.filtered(x, y, sample)
                    + small * second.filtered(x, y, sample);
                *dest = S::of((value + 1024).shr(11_u32).clamp(0, most));
            }
        }
    }
}
