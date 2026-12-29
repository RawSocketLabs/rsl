//! Predicts a rectangle from the samples around it (section 7.11.2).

use core::array;
use core::iter;
use core::ops::{Shl, Shr};

use media_picture::Plane;

use crate::tile::block::{Filter, Mode};
use crate::tile::canvas::{Area, Pixel};
use crate::tile::tables::{SLOPES, SMOOTH, TAPS};

/// The most samples that are used on one side: twice as many as the longest transform has.
const MOST: usize = 128;

/// Room for what comes before the first sample.
const BEFORE: usize = 16;

/// How many samples a side has at most to get values between them.
const MOST_BETWEEN: usize = 16;

/// Where a rectangle is in its plane.
#[derive(Clone, Copy, Debug)]
pub(super) struct Place {
    /// The number of its first row.
    pub(super) row: usize,

    /// The number of its first column.
    pub(super) column: usize,

    pub(super) width: usize,

    pub(super) height: usize,
}

impl Place {
    /// The first row and column, and the width and height, all in units of 4 samples.
    pub(super) fn new((row, column): (u32, u32), (width, height): (u32, u32)) -> Self {
        let [row, column, width, height] =
            [row, column, width, height].map(|units| 4 * units as usize);
        Self {
            row,
            column,
            width,
            height,
        }
    }
}

/// How much is there around a rectangle.
#[derive(Clone, Copy, Debug)]
pub(super) struct Near {
    /// How many samples of the row above are there. None if it is at the top of its tile.
    pub(super) above: usize,

    /// How many samples of the column to the left are there.
    pub(super) left: usize,
}

/// A row or column of samples.
#[derive(Clone)]
struct Side {
    /// The first one is at [`BEFORE`], and the corner comes before it. The others in front are only used if there are values
    /// between the samples.
    all: [i32; BEFORE + MOST + BEFORE],

    /// Whether there is a value between every two samples as well.
    is_fine: bool,
}

impl Side {
    /// `count` samples, of which those are given that are there. The last one is repeated, and `other` is there if there are
    /// none.
    fn new(count: usize, corner: i32, given: impl Iterator<Item = i32>, other: i32) -> Self {
        let mut all = [0; BEFORE + MOST + BEFORE];
        all[BEFORE - 1] = corner;
        let mut last = other;
        let mut given = given.fuse();
        for value in &mut all[BEFORE..BEFORE + count] {
            last = given.next().unwrap_or(last);
            *value = last;
        }
        Self {
            all,
            is_fine: false,
        }
    }

    /// The samples without the corner.
    fn samples(&self) -> &[i32] {
        &self.all[BEFORE..]
    }

    /// The value at `place` in 64ths of a sample, or of half of one if this is fine. 0 is the first sample.
    fn at(&self, place: i32) -> i32 {
        let part = place.shr(1_u32).rem_euclid(32);
        let whole = BEFORE.wrapping_add_signed(place.shr(6_u32) as isize);
        let (first, second) = (self.all[whole], self.all[whole + 1]);
        (first * (32 - part) + second * part + 16).shr(5_u32)
    }

    /// Makes the first `count` samples more like those next to them, but not the corner (section 7.11.2.12).
    fn smooth(&mut self, strength: Strength, count: usize) {
        let weights = match strength {
            Strength::None => return,
            Strength::Weak => [0, 4, 8, 4, 0],
            Strength::Medium => [0, 5, 6, 5, 0],
            Strength::Strong => [2, 4, 4, 4, 2],
        };
        let old = self.all;
        let old = &old[BEFORE - 1..=BEFORE - 1 + count];
        for (at, value) in self.all[BEFORE..BEFORE + count].iter_mut().enumerate() {
            let near = weights.iter().enumerate().map(|(step, weight)| {
                let near = (at + step).saturating_sub(1).min(count);
                weight * old[near]
            });
            *value = (near.sum::<i32>() + 8).shr(4_u32);
        }
    }

    /// Adds a value between every two of the first `count` samples (section 7.11.2.11).
    fn refine(&mut self, count: usize, most: i32) {
        let mut old = [0; MOST_BETWEEN + 3];
        let old = &mut old[..count + 3];
        old[1..count + 2].copy_from_slice(&self.all[BEFORE - 1..BEFORE + count]);
        old[0] = old[1];
        old[count + 2] = old[count + 1];
        self.all[BEFORE - 2] = old[0];
        for (at, near) in old.array_windows().enumerate() {
            let &[a, b, c, d] = near;
            let between = (9 * (b + c) - a - d + 8).shr(4_u32);
            self.all[BEFORE + 2 * at - 1] = between.clamp(0, most);
            self.all[BEFORE + 2 * at] = c;
        }
        self.is_fine = true;
    }
}

/// How much the samples of a side are mixed with those next to them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Strength {
    None,
    Weak,
    Medium,
    Strong,
}

impl Strength {
    /// `off` is how many degrees the direction is away from being at right angles to the side, and `length` the width and
    /// height together (section 7.11.2.9).
    fn new(length: usize, off: u32, is_smooth: bool) -> Self {
        // From how many degrees on it has each strength.
        let (weak, medium, strong) = match (is_smooth, length) {
            (false, ..=8) => (56, 90, 90),
            (false, ..=16) => (40, 90, 90),
            (false, ..=24) => (8, 16, 32),
            (false, ..=32) => (1, 4, 32),
            (true, ..=8) => (40, 64, 90),
            (true, ..=16) => (20, 48, 90),
            (true, ..=24) => (4, 4, 4),
            _ => (0, 0, 0),
        };
        if off >= strong {
            Self::Strong
        } else if off >= medium {
            Self::Medium
        } else if off >= weak {
            Self::Weak
        } else {
            Self::None
        }
    }
}

/// The samples around a rectangle.
pub(super) struct Around {
    above: Side,

    left: Side,

    place: Place,

    near: Near,

    /// How many bits a sample has.
    bits: u32,
}

impl Around {
    /// Takes the samples around `place`, which are among `samples`.
    pub(super) fn new<S: Pixel>(
        samples: Plane<'_, S>,
        bits: u32,
        place: Place,
        near: Near,
    ) -> Self {
        let Place { row, column, .. } = place;
        let at = |row: usize, column: usize| samples.row(row)[column].value();
        let (has_above, has_left) = (near.above > 0, near.left > 0);
        let middle = 1_i32.shl(bits - 1);
        let corner = match (has_above, has_left) {
            (true, true) => at(row - 1, column - 1),
            (true, false) => at(row - 1, column),
            (false, true) => at(row, column - 1),
            (false, false) => middle,
        };
        // Where one side is missing, it is the first sample of the other one all along.
        let no_above = if has_left { corner } else { middle - 1 };
        let no_left = if has_above {
            at(row - 1, column)
        } else {
            middle + 1
        };
        let count = place.width + place.height;
        let above = (0..near.above).map(|step| at(row - 1, column + step));
        let left = (0..near.left).map(|step| at(row + step, column - 1));
        Self {
            above: Side::new(count, corner, above, no_above),
            left: Side::new(count, corner, left, no_left),
            place,
            near,
            bits,
        }
    }

    /// Predicts it from the mean of the samples around it.
    fn mean<S: Pixel>(&self, area: &mut Area<'_, S>) {
        let above = &self.above.samples()[..area.width];
        let left = &self.left.samples()[..area.height];
        let (above, left) = match (self.near.above > 0, self.near.left > 0) {
            (true, true) => (above, left),
            (true, false) => (above, &[][..]),
            (false, true) => (&[][..], left),
            (false, false) => {
                let middle = S::of(1_i32.shl(self.bits - 1));
                area.rows().for_each(|row| row.fill(middle));
                return;
            }
        };
        // There are at most 128.
        let count = i32::try_from(above.len() + left.len()).unwrap_or(1);
        let sum: i32 = iter::chain(above, left).sum();
        let mean = S::of((sum + count / 2) / count);
        area.rows().for_each(|row| row.fill(mean));
    }

    /// Predicts each sample as the one of the three around that is nearest to what a slope would give.
    fn paeth<S: Pixel>(&self, area: &mut Area<'_, S>) {
        let corner = self.above.all[BEFORE - 1];
        for (row, &left) in area.rows().zip(self.left.samples()) {
            for (sample, &above) in row.iter_mut().zip(self.above.samples()) {
                let base = above + left - corner;
                let far = |value: i32| base.abs_diff(value);
                *sample = S::of(if far(left) <= far(above) && far(left) <= far(corner) {
                    left
                } else if far(above) <= far(corner) {
                    above
                } else {
                    corner
                });
            }
        }
    }

    /// Goes smoothly from the samples above to the last one on the left, from those on the left to the last one above, or
    /// both.
    fn smooth<S: Pixel>(&self, area: &mut Area<'_, S>, goes_down: bool, goes_across: bool) {
        let (width, height) = (area.width, area.height);
        let (above, left) = (self.above.samples(), self.left.samples());
        let (right, bottom) = (above[width - 1], left[height - 1]);
        // The weights for each length come after those for all shorter ones.
        let weights = |length: usize| SMOOTH[length - 4..].iter().map(|&weight| i32::from(weight));
        let shift = if goes_down && goes_across { 9 } else { 8 };
        for ((row, &left), down) in area.rows().zip(left).zip(weights(height)) {
            let above = above.iter().zip(weights(width));
            for (sample, (&above, across)) in row.iter_mut().zip(above) {
                let mut sum: i32 = 1_i32.shl(shift - 1);
                if goes_down {
                    sum += down * above + (256 - down) * bottom;
                }
                if goes_across {
                    sum += across * left + (256 - across) * right;
                }
                *sample = S::of(sum.shr(shift));
            }
        }
    }

    /// Changes the samples around so that lines from them get no steps.
    fn soften(&mut self, angle: i32, is_smooth: bool) {
        let Place { width, height, .. } = self.place;
        let length = width + height;
        if (91..180).contains(&angle) && length >= 24 {
            let (above, left) = (self.above.samples()[0], self.left.samples()[0]);
            let corner = self.above.all[BEFORE - 1];
            let corner = (5 * left + 6 * corner + 5 * above + 8).shr(4_u32);
            self.above.all[BEFORE - 1] = corner;
            self.left.all[BEFORE - 1] = corner;
        }
        let most = 1_i32.shl(self.bits) - 1;
        let sides = [
            // How far each side goes, and how much further if the lines come from beyond the rectangle.
            (&mut self.above, self.near.above, width, height, angle - 90),
            (&mut self.left, self.near.left, height, width, 180 - angle),
        ];
        for (side, there, side_length, further, off) in sides {
            // Lines from the other side only.
            if off >= 90 {
                continue;
            }
            let further = if off < 0 { further } else { 0 };
            let off = off.unsigned_abs();
            if there > 0 {
                // Beyond the end of the frame, only the samples of the other length count.
                let count = side_length.min(there) + further;
                side.smooth(Strength::new(length, off, is_smooth), count);
            }
            let longest = if is_smooth { 8 } else { MOST_BETWEEN };
            if off < 40 && length <= longest {
                side.refine(side_length + further, most);
            }
        }
    }

    /// Predicts it along lines, at an angle from 45 to 225 degrees less a few: 90 are from above, 180 from the left.
    fn lines<S: Pixel>(&self, area: &mut Area<'_, S>, angle: i32) {
        let slope = |angle: i32| i32::from(SLOPES[angle.unsigned_abs() as usize]);
        let (above, left) = (&self.above, &self.left);
        let (above_shift, left_shift) = (u32::from(above.is_fine), u32::from(left.is_fine));
        match angle {
            90 => {
                for row in area.rows() {
                    let above = above.samples().iter();
                    for (sample, &above) in row.iter_mut().zip(above) {
                        *sample = S::of(above);
                    }
                }
            }
            180 => {
                for (row, &left) in area.rows().zip(left.samples()) {
                    row.fill(S::of(left));
                }
            }
            ..90 => {
                let slope = slope(angle);
                // From the last sample on, all are the same.
                let last = area.width + area.height - 1;
                let end = i32::try_from(64 * last)
                    .unwrap_or(i32::MAX)
                    .shl(above_shift);
                for (down, row) in (1..).zip(area.rows()) {
                    let start = (down * slope).shl(above_shift);
                    let places = (start..).step_by(64_usize.shl(above_shift));
                    for (sample, place) in row.iter_mut().zip(places) {
                        *sample = S::of(above.at(place.min(end)));
                    }
                }
            }
            91..180 => {
                let (up, back) = (slope(180 - angle), slope(angle - 90));
                for (down, row) in (0..).zip(area.rows()) {
                    for (across, sample) in (0..).zip(row) {
                        let from_above = 64 * across - (down + 1) * up;
                        // The corner is one sample before the first one, on both sides.
                        *sample = S::of(if from_above >= -64 {
                            above.at(from_above.shl(above_shift))
                        } else {
                            let from_left = 64 * down - (across + 1) * back;
                            left.at(from_left.shl(left_shift))
                        });
                    }
                }
            }
            _ => {
                let slope = slope(270 - angle);
                for (down, row) in (0..).zip(area.rows()) {
                    for (across, sample) in (0..).zip(row) {
                        let place: i32 = 64 * down + (across + 1) * slope;
                        *sample = S::of(left.at(place.shl(left_shift)));
                    }
                }
            }
        }
    }

    /// Predicts it in a mode. `angle` is by how many steps of 3 degrees a direction differs from the usual one of the mode.
    /// `soften` says whether the samples around are changed before, and then whether there are blocks around that go
    /// smoothly.
    pub(super) fn predict<S: Pixel>(
        mut self,
        area: &mut Area<'_, S>,
        mode: Mode,
        angle: i8,
        soften: Option<bool>,
    ) {
        match mode {
            Mode::Dc | Mode::Luma => self.mean(area),
            Mode::Paeth => self.paeth(area),
            Mode::Smooth => self.smooth(area, true, true),
            Mode::SmoothVertical => self.smooth(area, true, false),
            Mode::SmoothHorizontal => self.smooth(area, false, true),
            Mode::Vertical => self.predict_lines(area, 90, angle, soften),
            Mode::Horizontal => self.predict_lines(area, 180, angle, soften),
            Mode::D45 => self.predict_lines(area, 45, angle, soften),
            Mode::D135 => self.predict_lines(area, 135, angle, soften),
            Mode::D113 => self.predict_lines(area, 113, angle, soften),
            Mode::D157 => self.predict_lines(area, 157, angle, soften),
            Mode::D203 => self.predict_lines(area, 203, angle, soften),
            Mode::D67 => self.predict_lines(area, 67, angle, soften),
        }
    }

    /// Predicts it along lines at an angle.
    fn predict_lines<S: Pixel>(
        &mut self,
        area: &mut Area<'_, S>,
        usual: i32,
        angle: i8,
        soften: Option<bool>,
    ) {
        let angle = usual + 3 * i32::from(angle);
        if let Some(is_smooth) = soften
            && angle != 90
            && angle != 180
        {
            self.soften(angle, is_smooth);
        }
        self.lines(area, angle);
    }

    /// Predicts it in parts of 4x2 samples, each from the samples around it, which may be predicted themselves
    /// (section 7.11.2.3).
    pub(super) fn filter<S: Pixel>(&self, area: &mut Area<'_, S>, filter: Filter) {
        const ROW: usize = 33;
        let taps = &TAPS[filter as usize];
        let most = area.most();
        // The samples with those above and those on the left.
        let mut all = [0_i32; ROW * ROW];
        all[..ROW].copy_from_slice(&self.above.all[BEFORE - 1..BEFORE - 1 + ROW]);
        let (rows, _) = all.as_chunks_mut::<ROW>();
        for (row, &left) in rows.iter_mut().skip(1).zip(self.left.samples()) {
            row[0] = left;
        }
        for row in (0..area.height).step_by(2) {
            for column in (0..area.width).step_by(4) {
                let at = ROW * row + column;
                let near: [i32; 7] = array::from_fn(|number| match number {
                    0..5 => all[at + number],
                    _ => all[at + (number - 4) * ROW],
                });
                for (number, taps) in taps.iter().enumerate() {
                    let products = near.iter().zip(taps);
                    let sum: i32 = products.map(|(near, &tap)| near * i32::from(tap)).sum();
                    // Half of a step is rounded away from 0, but what is negative becomes 0 anyway.
                    let value = (sum + 8).shr(4_u32).clamp(0, most);
                    all[at + ROW * (number / 4 + 1) + number % 4 + 1] = value;
                }
            }
        }
        let (rows, _) = all.as_chunks::<ROW>();
        for (row, values) in area.rows().zip(rows.iter().skip(1)) {
            for (sample, &value) in row.iter_mut().zip(&values[1..]) {
                *sample = S::of(value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Strength;

    /// Whether blocks around go smoothly, the lengths that a rule is for, and from how many degrees on there is which
    /// strength.
    type Rule = (bool, &'static [usize], &'static [(u32, u8)]);

    /// The rules of section 7.11.2.9, on both sides of each limit.
    #[test]
    fn a_side_is_mixed_as_much_as_its_length_and_the_angle_say() {
        let rules: [Rule; 8] = [
            (false, &[8], &[(0, 0), (56, 1)]),
            (false, &[12, 16], &[(0, 0), (40, 1)]),
            (false, &[20, 24], &[(0, 0), (8, 1), (16, 2), (32, 3)]),
            (false, &[32], &[(0, 1), (4, 2), (32, 3)]),
            (false, &[40, 48, 64, 80, 96, 128], &[(0, 3)]),
            (true, &[8], &[(0, 0), (40, 1), (64, 2)]),
            (true, &[12, 16], &[(0, 0), (20, 1), (48, 2)]),
            (true, &[20, 24], &[(0, 0), (4, 3)]),
        ];
        for (is_smooth, lengths, limits) in rules {
            for &length in lengths {
                // It is never 0 degrees off, as nothing is mixed then.
                for off in 1..90 {
                    let limit = limits.iter().rfind(|(from, _)| off >= *from);
                    let strength = Strength::new(length, off, is_smooth) as u8;
                    assert_eq!(Some(strength), limit.map(|limit| limit.1), "{length} {off}");
                }
            }
        }
    }
}
