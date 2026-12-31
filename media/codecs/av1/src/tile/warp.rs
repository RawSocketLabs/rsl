//! Local affine estimation and warped prediction (sections 7.10.4 and 7.11.3.5 to 7.11.3.8).

use core::ops::{Shl, Shr};

use media_picture::Plane;

use super::block::Block;
use super::interpolate::{Region, coordinate, round};
use super::motion::{Motion, NONE, Vector};
use super::tables::{RECIPROCALS, WARPED};
use super::{Pixel, Tile};

/// One whole sample in the affine model.
const ONE: i64 = 1 << 16;

/// Center of a neighboring block in luma samples and its motion in eighths.
#[derive(Clone, Copy)]
struct Point {
    /// Horizontal coordinate of the center sample.
    x: i64,

    /// Vertical coordinate of the center sample.
    y: i64,

    /// Displacement to the reference shared with the current block.
    vector: Vector,
}

impl Point {
    fn new(block: &Block, vector: Vector) -> Self {
        let (width, height) = block.size.units();
        Self {
            x: i64::from(4 * block.column + 2 * width - 1),
            y: i64::from(4 * block.row + 2 * height - 1),
            vector,
        }
    }
}

/// Up to eight neighboring samples in scan order (`CandList`).
pub(super) struct Points {
    /// The current block anchors the fit.
    center: Point,

    /// Eligible samples, in scan order.
    neighbors: [Point; 8],

    /// Length of the prefix used in the fit.
    count: usize,
}

impl<S: Pixel> Tile<'_, S> {
    /// Adjacent blocks with the same single reference. A large neighbor can cover a corner too.
    pub(super) fn warp_points(&self, block: &Block, motion: &Motion) -> Option<Points> {
        let blocks = &self.state.blocks;
        let (width, height) = block.size.units();
        let center = Point::new(block, motion.vectors[0]);
        let mut points = Points {
            center,
            neighbors: [center; 8],
            count: 0,
        };
        let limit = (4 * width.max(height)).clamp(16, 112);
        let mut seen = 0;
        let mut add = |neighbor: &Block| {
            let from = neighbor.motion();
            if seen >= 8 || from.references != [motion.references[0], NONE] {
                return;
            }
            let vector = from.vectors[0];
            let difference = u32::from(vector.row.abs_diff(center.vector.row))
                + u32::from(vector.column.abs_diff(center.vector.column));
            seen += 1;
            // If no vector is close enough the first one is used anyway.
            if seen == 1 || difference <= limit {
                points.neighbors[points.count] = Point::new(neighbor, vector);
                points.count += usize::from(difference <= limit);
            }
        };
        let above = block.row > self.rows.start;
        let left = block.column > self.columns.start;
        let mut corner = above && left;
        let mut right = above && width.max(height) <= 16 && block.column + width < self.columns.end;
        if above {
            let row = block.row - 1;
            let first = blocks.get(row, block.column);
            let span = first.size.units().0;
            if width <= span {
                corner &= first.column == block.column;
                right &= first.column + span <= block.column + width;
                add(first);
            } else {
                let mut column = block.column;
                while column < (block.column + width).min(self.columns.end) {
                    let next = blocks.get(row, column);
                    add(next);
                    column += width.min(next.size.units().0);
                }
            }
        }
        if left {
            let column = block.column - 1;
            let first = blocks.get(block.row, column);
            if height <= first.size.units().1 {
                corner &= first.row == block.row;
                add(first);
            } else {
                let mut row = block.row;
                while row < (block.row + height).min(self.rows.end) {
                    let next = blocks.get(row, column);
                    add(next);
                    row += height.min(next.size.units().1);
                }
            }
        }
        if corner {
            add(blocks.get(block.row - 1, block.column - 1));
        }
        if right && let Some(next) = blocks.written(block.row - 1, block.column + width) {
            add(next);
        }
        points.count = points.count.max(1);
        (seen != 0).then_some(points)
    }
}

/// Rounds a signed fixed-point number, halves away from zero.
fn signed(value: i64, shift: u32) -> i64 {
    if shift == 0 {
        return value;
    }
    value.signum() * (value.abs() + 1_i64.shl(shift - 1)).shr(shift)
}

/// Approximates division by multiplication with the prescribed reciprocal (`resolve_divisor`).
fn divisor(d: i64) -> (i64, u32) {
    let magnitude = d.abs();
    let n = magnitude.ilog2();
    let remainder = magnitude - 1_i64.shl(n);
    let index = if n > 8 {
        signed(remainder, n - 8)
    } else {
        remainder.shl(8 - n)
    };
    (
        d.signum() * i64::from(RECIPROCALS[usize::try_from(index).expect("fraction in 0..=256")]),
        n + 14,
    )
}

impl Points {
    /// Fits the affine transform to displacements relative to the current center. A singular or excessive shear
    /// falls back to translation.
    pub(super) fn fit(&self) -> Option<Warp> {
        let mut a = [0_i64; 3];
        let mut b = [0_i64; 4];
        let center = self.center;
        let product = |x: i64, y: i64| (x * y).shr(2_u32) + x + y;
        for point in &self.neighbors[..self.count] {
            let x = (point.x - center.x) * 8;
            let y = (point.y - center.y) * 8;
            let dx = i64::from(point.vector.column) - i64::from(center.vector.column);
            let dy = i64::from(point.vector.row) - i64::from(center.vector.row);
            if dx.abs() >= 256 || dy.abs() >= 256 {
                continue;
            }
            a[0] += product(x, x) + 8;
            a[1] += product(x, y) + 4;
            a[2] += product(y, y) + 8;
            b[0] += product(x, x + dx) + 8;
            b[1] += product(y, x + dx) + 4;
            b[2] += product(x, y + dy) + 4;
            b[3] += product(y, y + dy) + 8;
        }
        let determinant = a[0] * a[2] - a[1] * a[1];
        if determinant == 0 {
            return None;
        }
        let (factor, shift) = divisor(determinant);
        let divide = |v: i64, offset: i64| {
            let scaled = v * factor;
            let value = if shift < 16 {
                scaled.shl(16 - shift)
            } else {
                signed(scaled, shift - 16)
            };
            value.clamp(offset - 8191, offset + 8191)
        };
        let xx = divide(a[2] * b[0] - a[1] * b[1], ONE);
        let xy = divide(a[0] * b[1] - a[1] * b[0], 0);
        let yx = divide(a[2] * b[2] - a[1] * b[3], 0);
        let yy = divide(a[0] * b[3] - a[1] * b[2], ONE);
        let offset = |motion: i16, x: i64, y: i64| {
            (i64::from(motion) * 8192 - center.x * x - center.y * y)
                .clamp(-(1 << 23), (1 << 23) - 1)
        };
        let tx = offset(center.vector.column, xx - ONE, xy);
        let ty = offset(center.vector.row, yx, yy - ONE);
        Warp::new([tx, ty, xx, xy, yx, yy])
    }
}

/// One validated affine model and its two shears.
#[derive(Clone, Copy, Debug)]
pub(super) struct Warp {
    /// Translation followed by the four matrix entries, with 16 fractional bits.
    params: [i64; 6],

    /// Horizontal and vertical factors rounded to multiples of 64.
    shear: [i32; 4],
}

impl Warp {
    /// Derives the shear factors. The limits also bound both filter indices (`setup_shear`).
    pub(super) fn new(params: [i64; 6]) -> Option<Self> {
        let [_, _, xx, xy, yx, yy] = params;
        if xx <= 0 {
            return None;
        }
        let (factor, shift) = divisor(xx);
        let gamma = signed(yx * ONE * factor, shift);
        let delta = yy - signed(xy * yx * factor, shift) - ONE;
        let shear = [xx - ONE, xy, gamma, delta]
            .map(|v| i32::try_from(signed(v.clamp(-32768, 32767), 6) * 64).expect("clipped shear"));
        let [a, b, c, d] = shear.map(i32::abs);
        if 4 * a + 7 * b >= 65536 || 4 * (c + d) >= 65536 {
            return None;
        }
        Some(Self { params, shear })
    }

    /// Projects each 8x8 center and filters the samples around it at 1/64-sample intervals.
    pub(super) fn predict<S: Pixel>(
        &self,
        region: Region,
        step: (u32, u32),
        samples: Plane<'_, S>,
        output: &mut [i32],
    ) {
        let Region { at, rounding, .. } = region;
        let [tx, ty, xx, xy, yx, yy] = self.params;
        let [a, b, c, d] = self.shear;
        let last_row = coordinate(samples.height() - 1);
        let last_column = coordinate(samples.width() - 1);
        let (dx, dy) = (i64::from(step.0), i64::from(step.1));
        let kernel = |offset| &WARPED[(round(offset, 10) + 64).cast_unsigned() as usize];
        for y in (0..at.height).step_by(8) {
            for x in (0..at.width).step_by(8) {
                let sx = i64::from(coordinate(at.column + x + 4)) * dx;
                let sy = i64::from(coordinate(at.row + y + 4)) * dy;
                let px = (xx * sx + xy * sy + tx).div_euclid(dx);
                let py = (yx * sx + yy * sy + ty).div_euclid(dy);
                let split = |v: i64| {
                    let whole = i32::try_from(v.div_euclid(ONE))
                        .expect("an affine AV1 coordinate fits in i32");
                    let fraction = i32::try_from(v.rem_euclid(ONE)).expect("16 fractional bits");
                    (whole, fraction)
                };
                let (ix, fx) = split(px);
                let (iy, fy) = split(py);
                let mut rows = [[0_i32; 8]; 15];
                for (r, line) in (-7..8).zip(&mut rows) {
                    let source = samples.row((iy + r).clamp(0, last_row).cast_unsigned() as usize);
                    for (s, value) in (-4..4).zip(line) {
                        let weights = kernel(fx + a * s + b * r);
                        let mut sum = 0;
                        for (col, &weight) in (ix + s - 3..).zip(weights) {
                            sum += source[col.clamp(0, last_column).cast_unsigned() as usize]
                                .value()
                                * i32::from(weight);
                        }
                        *value = round(sum, rounding.across);
                    }
                }
                for (r, row) in (-4..4).zip(0..(at.height - y).min(8)) {
                    for (s, col) in (-4..4).zip(0..(at.width - x).min(8)) {
                        let weights = kernel(fy + c * s + d * r);
                        let mut sum = 0;
                        for (line, &weight) in rows[row..].iter().zip(weights) {
                            sum += line[col] * i32::from(weight);
                        }
                        output[(y + row) * at.width + x + col] = round(sum, rounding.down);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ONE, Point, Points, Vector, Warp, divisor};

    #[test]
    fn a_singular_fit_or_excessive_shear_falls_back_to_translation() {
        let center = Point {
            x: 0,
            y: 0,
            vector: Vector::ZERO,
        };
        let mut neighbors = [center; 8];
        neighbors[0].vector.column = 256;
        let points = Points {
            center,
            neighbors,
            count: 1,
        };
        assert!(points.fit().is_none());
        let shear = |xy, yx| Warp::new([0, 0, ONE, xy, yx, ONE]);
        assert!(shear(0, 0).is_some());
        assert!(shear(9408, 0).is_none());
        assert!(shear(0, 16384).is_none());
        assert!(shear(0, 16320).is_some());
        assert_eq!(divisor(2047), (8192, 24));
    }
}
