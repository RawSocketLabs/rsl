//! Predicts blocks from the samples next to them (section 8.3).

use core::array;
use core::ops::{Shl, Shr};

use crate::Error;
use crate::decoder::canvas::{Canvas, Pixel};

/// Which samples next to a block are there to predict it from.
#[derive(Clone, Copy)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each of them is about another side"
)]
pub(crate) struct Sides {
    /// Those on the left.
    pub(crate) left: bool,

    /// Those above.
    pub(crate) above: bool,

    /// The one above on the left.
    pub(crate) corner: bool,

    /// Those above on the right.
    pub(crate) right: bool,
}

/// How a large block is predicted: one of luma with 16x16 samples, or one of color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Each column is as the sample above it.
    Vertical,

    /// Each row is as the sample on the left of it.
    Horizontal,

    /// The mean of what is around it.
    Mean,

    /// A slope.
    Plane,
}

impl Mode {
    /// `Intra16x16PredMode`, from 0 to 3.
    pub(crate) const fn of_luma(mode: u8) -> Self {
        match mode {
            0 => Self::Vertical,
            1 => Self::Horizontal,
            2 => Self::Mean,
            _ => Self::Plane,
        }
    }

    /// `intra_chroma_pred_mode`, from 0 to 3.
    pub(crate) const fn of_color(mode: u8) -> Self {
        match mode {
            0 => Self::Mean,
            1 => Self::Horizontal,
            2 => Self::Vertical,
            _ => Self::Plane,
        }
    }

    /// Makes sure that all is there that it needs.
    fn check(self, sides: Sides, name: &'static str) -> Result<(), Error> {
        let is_possible = match self {
            Self::Vertical => sides.above,
            Self::Horizontal => sides.left,
            Self::Mean => true,
            Self::Plane => sides.left && sides.above && sides.corner,
        };
        if is_possible {
            Ok(())
        } else {
            Err(Error::Value(name))
        }
    }
}

/// The samples around a block of N by N, in a line that starts at the lowest one on the left, goes up to the corner,
/// which is number N, and then to the right, for twice as many as the block is wide.
struct Line<const N: usize>([i32; 25]);

impl<const N: usize> Line<N> {
    /// Missing ones on the right are the same as the last one before them. All others that are missing are 0.
    fn new<S: Pixel>(canvas: &Canvas<'_, S>, at: usize, sides: Sides) -> Self {
        let mut line = [0; 25];
        let (samples, stride) = (&canvas.samples, canvas.stride);
        if sides.left {
            for (y, value) in line[..N].iter_mut().rev().enumerate() {
                *value = samples[at + y * stride - 1].value();
            }
        }
        if sides.corner {
            line[N] = samples[at - stride - 1].value();
        }
        if sides.above {
            let count = if sides.right { 2 * N } else { N };
            let above = &samples[at - stride..][..count];
            for (value, sample) in line[N + 1..].iter_mut().zip(above) {
                *value = sample.value();
            }
            let last = line[N + count];
            line[N + 1 + count..].fill(last);
        }
        Self(line)
    }

    /// The same, smoothed as for blocks of 8x8 (section 8.3.2.2.1).
    fn smoothed(&self, sides: Sides) -> Self {
        let is_there = |index: usize| match index {
            _ if index < N => sides.left,
            _ if index == N => sides.corner,
            _ => sides.above && index <= 3 * N,
        };
        let line = &self.0;
        Self(array::from_fn(|index| {
            // At the ends, a sample counts for the one that is missing.
            let near = |other: usize| line[if is_there(other) { other } else { index }];
            let before = near(index.checked_sub(1).unwrap_or(index));
            (before + 2 * line[index] + near(index + 1) + 2).shr(2)
        }))
    }

    /// The mean of two samples that are next to each other.
    fn two(&self, index: usize) -> i32 {
        (self.0[index] + self.0[index + 1] + 1).shr(1)
    }

    /// The mean of three samples, of which the middle one counts twice.
    fn three(&self, middle: usize) -> i32 {
        let line = &self.0;
        (line[middle - 1] + 2 * line[middle] + line[middle + 1] + 2).shr(2)
    }

    /// A sample of the block with a mode from 0 to 8, other than 2.
    fn sample<const MODE: u8>(&self, x: usize, y: usize) -> i32 {
        /// The corner is number N, so the first sample above is one further.
        const fn above(n: usize, index: usize) -> usize {
            n + 1 + index
        }
        let line = &self.0;
        match MODE {
            0 => line[above(N, x)],
            1 => line[N - 1 - y],
            // Down to the left.
            3 if x + y == 2 * N - 2 => (line[3 * N - 1] + 3 * line[3 * N] + 2).shr(2),
            3 => self.three(above(N, x + y + 1)),
            // Down to the right.
            4 => self.three(N + x - y),
            // Down, a bit to the right.
            5 => match 2 * x + 1 {
                twice if twice < y => self.three(N + 1 + 2 * x - y),
                _ if y.is_multiple_of(2) => self.two(N + x - y / 2),
                _ => self.three(N + x - y / 2),
            },
            // To the right, a bit down.
            6 => match 2 * y + 1 {
                twice if twice < x => self.three(N - 1 + x - 2 * y),
                _ if x.is_multiple_of(2) => self.two(N - 1 + x / 2 - y),
                _ => self.three(N + x / 2 - y),
            },
            // Down, a bit to the left.
            7 if y.is_multiple_of(2) => self.two(above(N, x + y / 2)),
            7 => self.three(above(N, x + y / 2 + 1)),
            // To the right, a bit up.
            _ => {
                let down = y + x / 2;
                if x + 2 * y > 2 * N - 3 {
                    line[0]
                } else if x + 2 * y == 2 * N - 3 {
                    (line[1] + 3 * line[0] + 2).shr(2)
                } else if x.is_multiple_of(2) {
                    self.two(N - 2 - down)
                } else {
                    self.three(N - 2 - down)
                }
            }
        }
    }

    /// Mode 2: the mean of the samples on the left and above, or whichever there are. `middle` if none are.
    fn mean(&self, sides: Sides, middle: i32) -> i32 {
        let left = || self.0[..N].iter().sum::<i32>();
        let above = || self.0[N + 1..][..N].iter().sum::<i32>();
        // N is 4 or 8.
        let bits = N.trailing_zeros();
        let half = 1_i32.shl(bits - 1);
        match (sides.left, sides.above) {
            (true, true) => (left() + above() + 2 * half).shr(bits + 1),
            (true, false) => (left() + half).shr(bits),
            (false, true) => (above() + half).shr(bits),
            (false, false) => middle,
        }
    }
}

impl<S: Pixel> Canvas<'_, S> {
    /// Predicts a block of 4x4 or 8x8 samples whose first one is `at`, with a mode from 0 to 8 (`Intra4x4PredMode` or
    /// `Intra8x8PredMode`).
    pub(crate) fn predict<const N: usize>(
        &mut self,
        at: usize,
        mode: u8,
        sides: Sides,
    ) -> Result<(), Error> {
        let is_possible = match mode {
            0 | 3 | 7 => sides.above,
            1 | 8 => sides.left,
            2 => true,
            _ => sides.left && sides.above && sides.corner,
        };
        if !is_possible {
            return Err(Error::Value("intra prediction mode"));
        }
        let mut line = Line::<N>::new(self, at, sides);
        if N == 8 {
            line = line.smoothed(sides);
        }
        match mode {
            0 => self.draw::<N, 0>(at, &line),
            1 => self.draw::<N, 1>(at, &line),
            2 => self.fill(at, N, N, line.mean(sides, self.middle())),
            3 => self.draw::<N, 3>(at, &line),
            4 => self.draw::<N, 4>(at, &line),
            5 => self.draw::<N, 5>(at, &line),
            6 => self.draw::<N, 6>(at, &line),
            7 => self.draw::<N, 7>(at, &line),
            _ => self.draw::<N, 8>(at, &line),
        }
        Ok(())
    }

    /// Makes a block from the samples around it, with a mode other than 2.
    fn draw<const N: usize, const MODE: u8>(&mut self, at: usize, line: &Line<N>) {
        let rows = self.samples[at..].chunks_mut(self.stride).take(N);
        for (y, row) in rows.enumerate() {
            for (x, sample) in row[..N].iter_mut().enumerate() {
                *sample = S::of(line.sample::<MODE>(x, y));
            }
        }
    }

    /// Half of all values are below this one.
    pub(crate) const fn middle(&self) -> i32 {
        i32::midpoint(self.most, 1)
    }

    /// Predicts a block of 16x16 samples whose first one is `at` (section 8.3.3).
    pub(crate) fn predict_sixteen(
        &mut self,
        at: usize,
        mode: Mode,
        sides: Sides,
    ) -> Result<(), Error> {
        mode.check(sides, "Intra16x16PredMode")?;
        if mode == Mode::Mean {
            let mean = self.mean(at, (16, 16), sides.left, sides.above);
            self.fill(at, 16, 16, mean.unwrap_or(self.middle()));
        } else {
            self.predict_large(at, mode, (16, 16));
        }
        Ok(())
    }

    /// Predicts the 8 samples in a row that a macroblock has in a plane of color, and as many rows as `height` says,
    /// 8 or 16 (section 8.3.4). `halves` says whether there are samples on the left of the first half of the rows, and of
    /// the second one.
    pub(crate) fn predict_color(
        &mut self,
        at: usize,
        mode: Mode,
        height: usize,
        sides: Sides,
        halves: [bool; 2],
    ) -> Result<(), Error> {
        mode.check(sides, "intra_chroma_pred_mode")?;
        if mode != Mode::Mean {
            self.predict_large(at, mode, (8, height));
            return Ok(());
        }
        // Each block of 4x4 has its own mean. Nothing around the macroblock changes meanwhile.
        for y in (0..height).step_by(4) {
            let has_left = halves[2 * y / height];
            for x in [0, 4] {
                let (left, above) = match (x, y) {
                    // Those above are nearer.
                    (4, 0) if sides.above => (false, true),
                    // Those on the left are.
                    (0, 4..) if has_left => (true, false),
                    _ => (has_left, sides.above),
                };
                let row = at + y * self.stride;
                let mean = self.mean_of(at + x, row, left, above);
                self.fill(row + x, 4, 4, mean.unwrap_or(self.middle()));
            }
        }
        Ok(())
    }

    /// The mean of the 4 samples above the one at `column` and of the 4 on the left of the one at `row` and below it.
    fn mean_of(&self, column: usize, row: usize, left: bool, above: bool) -> Option<i32> {
        let mut sum = 0;
        if left {
            let samples = self.samples[row - 1..].iter().step_by(self.stride);
            sum += samples.take(4).map(|sample| sample.value()).sum::<i32>();
        }
        if above {
            let samples = &self.samples[column - self.stride..][..4];
            sum += samples.iter().map(|sample| sample.value()).sum::<i32>();
        }
        match (left, above) {
            (true, true) => Some((sum + 4).shr(3)),
            (false, false) => None,
            _ => Some((sum + 2).shr(2)),
        }
    }

    /// The mean of the samples on the left of a block and above it, or whichever there are.
    fn mean(&self, at: usize, size: (usize, usize), left: bool, above: bool) -> Option<i32> {
        let mut sum = 0;
        let mut count = 0;
        if left {
            let samples = self.samples[at - 1..].iter().step_by(self.stride);
            sum += samples
                .take(size.1)
                .map(|sample| sample.value())
                .sum::<i32>();
            count += size.1;
        }
        if above {
            let samples = &self.samples[at - self.stride..][..size.0];
            sum += samples.iter().map(|sample| sample.value()).sum::<i32>();
            count += size.0;
        }
        // It is a power of two if it isn't 0.
        let bits = count.trailing_zeros();
        (count > 0).then(|| (sum + 1_i32.shl(bits - 1)).shr(bits))
    }

    /// Predicts a block from whole rows and columns around it.
    fn predict_large(&mut self, at: usize, mode: Mode, (width, height): (usize, usize)) {
        let stride = self.stride;
        match mode {
            Mode::Vertical => {
                for y in 0..height {
                    self.samples
                        .copy_within(at - stride..at - stride + width, at + y * stride);
                }
            }
            Mode::Horizontal => {
                for y in 0..height {
                    let row = at + y * stride;
                    let left = self.samples[row - 1];
                    self.samples[row..row + width].fill(left);
                }
            }
            Mode::Mean | Mode::Plane => self.predict_slope(at, width, height),
        }
    }

    /// Sections 8.3.3.4 and 8.3.4.4. The slope is the best fit to the row above and to the column on the left.
    fn predict_slope(&mut self, at: usize, width: usize, height: usize) {
        let stride = self.stride;
        let corner = at - stride - 1;
        let above = self.slope(corner, 1, width);
        let left = self.slope(corner, stride, height);
        let last =
            self.samples[corner + width].value() + self.samples[corner + height * stride].value();
        // How far the middle is from the first sample.
        let half = |size: usize| if size == 16 { 7 } else { 3 };
        let start = 16 * last - half(width) * above - half(height) * left + 16;
        let most = self.most;
        let rows = self.samples[at..].chunks_mut(stride).take(height);
        for (y, row) in (0..).zip(rows) {
            for (x, sample) in (0..).zip(&mut row[..width]) {
                let value = (start + x * above + y * left).shr(5_u32);
                *sample = S::of(value.clamp(0, most));
            }
        }
    }

    /// How much a line of samples rises from one to the next, times 32. The first one is at `corner`, which is not
    /// counted in `size`: 8 or 16.
    fn slope(&self, corner: usize, step: usize, size: usize) -> i32 {
        let middle = corner + size / 2 * step;
        let mut sum = 0;
        for (weight, distance) in (1..).zip((1..=size / 2).map(|index| index * step)) {
            let rise =
                self.samples[middle + distance].value() - self.samples[middle - distance].value();
            sum += weight * rise;
        }
        if size == 16 {
            (5 * sum + 32).shr(6)
        } else {
            (34 * sum + 32).shr(6)
        }
    }
}
