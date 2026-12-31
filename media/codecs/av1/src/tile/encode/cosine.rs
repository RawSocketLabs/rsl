//! Forward cosine transforms and closed-loop reconstruction for quantized blocks.

use core::array;

use media_picture::{Plane, PlaneMut};

use super::{dc, padded};
use crate::tile::canvas::Area;
use crate::tile::inverse::{COSINES, Inverse};
use crate::tile::size::TransformSize;
use crate::tile::tables::{AC_STEPS, DC_STEPS};
use crate::tile::transform::TransformKind;

/// Quantize one plane and leave the samples its neighbors will predict from.
pub(super) fn encode(
    source: Plane<'_, u8>,
    output: PlaneMut<'_, u8>,
    reference: Option<&[[u8; 8]; 8]>,
    plane: usize,
    (x, y): (usize, usize),
    has_left: bool,
    quantizer: u8,
) -> [i32; 64] {
    let (size, width) = if plane == 0 {
        (TransformSize::T8x8, 8)
    } else {
        (TransformSize::T4x4, 4)
    };
    let (x, y) = (x * width, y * width);
    let stride = output.stride();
    let samples = output.into_samples();
    let start = y * stride + x;
    let mean = if reference.is_none() {
        dc(x, y, has_left, width.to_le_bytes()[0], |i, j| {
            i32::from(samples[j * stride + i])
        })
    } else {
        0
    };
    let mut area = Area {
        samples: &mut samples[start..],
        stride,
        width,
        height: width,
        bits: 8,
    };
    for (j, row) in area.rows().enumerate() {
        if let Some(reference) = reference {
            row.copy_from_slice(&reference[j][..width]);
        } else {
            row.fill(mean.to_le_bytes()[0]);
        }
    }
    let residual = |i, j| padded(source, x + i, y + j) - i32::from(area.samples[j * stride + i]);
    let mut values = [0; 64];
    if width == 8 {
        forward::<8>(residual, &mut values);
    } else {
        forward::<4>(residual, &mut values);
    }
    let index = usize::from(quantizer);
    let dc = i32::from(DC_STEPS[0][index]);
    let ac = i32::from(AC_STEPS[0][index]);
    let mut restored = [0; 64];
    let mut rows = 0;
    for (i, value) in values[..width * width].iter_mut().enumerate() {
        let step = if i == 0 { dc } else { ac };

        // Leave a wider interval around zero on predicted pictures. Near
        // half a step, rounding can keep sending opposite corrections on
        // successive pictures even though the source hasn't changed.
        if reference.is_some() && 3 * value.abs() < 2 * step {
            *value = 0;
            continue;
        }
        let level = value.signum() * ((value.abs() + step / 2) / step);
        *value = level;
        if level != 0 {
            restored[i] = level * step;
            rows = 1 + i / width;
        }
    }
    if rows != 0 {
        Inverse {
            size,
            kind: Some(TransformKind::COSINES),
            values: &restored,
            rows,
        }
        .add_to(&mut area);

        // At fine steps the rounding in the inverse transform can cost
        // more than the correction saves. Keep only an improvement to
        // the visible samples, restoring the exact prediction on a tie.
        if let Some(prediction) = reference {
            let mut gain = 0_i32;
            for (j, row) in area.rows().take(source.height() - y).enumerate() {
                let wanted = &source.row(y + j)[x..];
                for ((&before, &after), &target) in prediction[j].iter().zip(&*row).zip(wanted) {
                    gain += i32::from(target.abs_diff(before)).pow(2)
                        - i32::from(target.abs_diff(after)).pow(2);
                }
            }
            if gain <= 0 {
                for (row, original) in area.rows().zip(prediction) {
                    row.copy_from_slice(&original[..width]);
                }
                return [0; 64];
            }
        }
    }
    values
}

/// Cosine basis with 12 fractional bits. The constant row is scaled by
/// 1/sqrt(2) so that every row has squared length N/2.
const fn basis<const N: usize>() -> [[i32; N]; N] {
    let mut rows = [[COSINES[32]; N]; N];
    let mut k = 1;
    while k < N {
        let mut i = 0;
        while i < N {
            let angle = ((2 * i + 1) * k * (64 / N)) % 256;
            let angle = if angle > 128 { 256 - angle } else { angle };
            rows[k][i] = if angle > 64 {
                -COSINES[128 - angle]
            } else {
                COSINES[angle]
            };
            i += 1;
        }
        k += 1;
    }
    rows
}

/// The inverse transform divides by 16 for 4×4 and by 32 for 8×8.
/// Dividing those by (N/2)² gives the forward multipliers 4 and 2.
/// Keep four fractional bits between passes. Even the second dot product
/// fits in i32 (8 × 4096 × 32640).
fn forward<const N: usize>(residual: impl Fn(usize, usize) -> i32, values: &mut [i32]) {
    let basis = const { basis::<N>() };
    let dot = |row: [i32; N], weights: [i32; N]| {
        row.iter().zip(weights).map(|(&v, w)| v * w).sum::<i32>()
    };
    let mut transposed = [[0; N]; N];
    for y in 0..N {
        let row = array::from_fn(|x| residual(x, y));
        for (column, weights) in transposed.iter_mut().zip(basis) {
            column[y] = (dot(row, weights) + 128) >> 8;
        }
    }
    let shift = if N == 4 { 14 } else { 15 };
    for (row, weights) in values.as_chunks_mut::<N>().0.iter_mut().zip(basis) {
        for (value, column) in row.iter_mut().zip(transposed) {
            *value = (dot(column, weights) + (1 << (shift - 1))) >> shift;
        }
    }
}
