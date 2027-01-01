//! Mixing predictions with constant weights or a mask (sections 7.11.3.11 to 7.11.3.15).

use super::block::Mode;
use super::interpolate::round;
use super::tables::{INTRA_WEIGHTS, PROFILES, WEDGES};

/// How to mix two predictions. A mask of sample differences or a wedge is computed once at luma resolution.
#[derive(Clone, Copy, Debug)]
pub(super) enum Mix {
    /// A single reference.
    Single,

    /// Two references with these weights in sixteenths.
    Weighted([i32; 2]),

    /// The weight of the intra prediction falls with distance from the edge.
    Intra(Mode),

    /// The weight depends on the difference between the predictions. The flag reverses the weights.
    Difference(bool),

    /// A straight boundary with a soft transition, identified by index and sign.
    Wedge(usize, bool),
}

/// Weights in sixteenths from the distances of the two references in display order.
pub(super) fn distance([first, second]: [i16; 2]) -> [i32; 2] {
    let (a, b) = (first.min(31), second.min(31));
    let small = a.min(b);
    let large = a.max(b);
    let index = [3, 5, 7]
        .iter()
        .position(|factor| small * factor > 2 * large)
        .unwrap_or(3);
    let high = [9, 11, 12, 13][index];
    if a < b {
        [high, 16 - high]
    } else {
        [16 - high, high]
    }
}

/// A sample in one of six orientations of the 64x64 master mask.
fn master(direction: u8, y: usize, x: usize) -> u8 {
    let diagonal = |row: usize, column: usize| {
        let index = (column + row.div_ceil(2)).saturating_sub(16).min(63);
        PROFILES[1 + row % 2][index]
    };
    match direction {
        0 => PROFILES[0][y],
        1 => PROFILES[0][x],
        2 => diagonal(x, y),
        3 => diagonal(y, x),
        4 => 64 - diagonal(y, 63 - x),
        _ => 64 - diagonal(x, 63 - y),
    }
}

/// Crops the requested part of the master mask. The mean of its top and left edges determines the sign.
fn wedge(output: &mut [u8], width: usize, height: usize, index: usize, sign: bool) {
    let shape = match width.cmp(&height) {
        core::cmp::Ordering::Less => 0,
        core::cmp::Ordering::Greater => 1,
        core::cmp::Ordering::Equal => 2,
    };
    let [direction, x, y] = WEDGES[shape][index];
    let left = 32 - usize::from(x) * width / 8;
    let top = 32 - usize::from(y) * height / 8;
    let mut sum = 0;
    for (y, row) in output.chunks_exact_mut(width).take(height).enumerate() {
        for (x, value) in row.iter_mut().enumerate() {
            *value = master(direction, top + y, left + x);
            if x == 0 || y == 0 {
                sum += usize::from(*value);
            }
        }
    }
    let count = width + height - 1;
    let flip = (sum + count / 2) / count < 32;
    if flip != sign {
        for value in &mut output[..width * height] {
            *value = 64 - *value;
        }
    }
}

impl Mix {
    /// Sets up the weights of the luma plane, including their sign.
    pub(super) fn prepare(
        self,
        output: &mut [u8],
        size: (usize, usize),
        first: &[i32],
        second: &[i32],
        shift: u32,
    ) {
        let (width, height) = size;
        match self {
            Self::Wedge(index, sign) => wedge(output, width, height, index, sign),
            Self::Difference(sign) => {
                for ((mask, &a), &b) in output
                    .iter_mut()
                    .take(width * height)
                    .zip(first)
                    .zip(second)
                {
                    let delta = round((a - b).abs(), shift);
                    let weight = (38 + delta / 16).min(64).to_le_bytes()[0];
                    *mask = if sign { 64 - weight } else { weight };
                }
            }
            _ => {}
        }
    }

    /// The weight of a sample. Wedges and differences are averaged over the corresponding luma samples.
    pub(super) fn weight(
        self,
        mask: &[u8],
        size: (usize, usize),
        step: (usize, usize),
        x: usize,
        y: usize,
    ) -> i32 {
        let (width, height) = size;
        if let Self::Intra(mode) = self {
            let index = match mode {
                Mode::Vertical => y,
                Mode::Horizontal => x,
                Mode::Smooth => x.min(y),
                _ => return 32,
            };
            return INTRA_WEIGHTS[index * (128 / width.max(height))].into();
        }
        let (dx, dy) = step;
        let stride = width * dx;
        let at = y * dy * stride + x * dx;
        let pair = |at| i32::from(mask[at]) + i32::from(mask[at + dx - 1]);
        (pair(at) + pair(at + (dy - 1) * stride) + 2) / 4
    }
}
