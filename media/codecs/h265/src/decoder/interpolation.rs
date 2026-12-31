//! Fractional sample filters and weighted prediction (8.5.3.3).
//! Both lists retain their extra precision until the final combination.

use media_picture::{Picture, Plane, Sample};

use super::inter::Part;
use super::map::Motion;
use super::tree::{Trees, sample};
use crate::Prediction;

// Horizontal and vertical filters have a gain of 64. Phase zero is
// represented separately to avoid additional reads at integer positions.
const LUMA: [[i32; 8]; 3] = [
    [-1, 4, -10, 58, 17, -5, 1, 0],
    [-1, 4, -11, 40, 40, -11, 4, -1],
    [0, 1, -5, 17, 58, -10, 4, -1],
];
const CHROMA: [[i32; 4]; 7] = [
    [-2, 58, 10, -2],
    [-4, 54, 16, -2],
    [-6, 46, 28, -4],
    [-4, 36, 36, -4],
    [-4, 28, 46, -6],
    [-2, 16, 54, -4],
    [-2, 10, 58, -2],
];

/// Filter a band at a time, independent of the height of the partition.
const BAND: usize = 16;

/// Scratch for one band of a single component.
pub(super) struct Samples {
    /// Predictions for each list in raster order.
    lists: [[i32; 64 * BAND]; 2],

    /// Intermediate horizontal results, including vertical filter margins.
    rows: [i32; 64 * (BAND + 7)],
}

impl Samples {
    pub(super) fn new() -> Self {
        Self {
            lists: [[0; 64 * BAND]; 2],
            rows: [0; 64 * (BAND + 7)],
        }
    }
}

/// Displacement on a component grid. For 4:4:4 and the vertical axis
/// of 4:2:2 only even chroma phases can occur.
#[derive(Clone, Copy)]
struct Axis {
    /// Whole samples, rounded down even for negative motion.
    whole: isize,

    /// Index in the quarter- or eighth-sample filter bank, zero for integer.
    phase: usize,
}

impl Axis {
    fn new(value: i16, step: usize, chroma: bool) -> Self {
        let shift = 2 + u8::from(step == 2);
        let fraction = value.cast_unsigned() & ((1 << shift) - 1);
        Self {
            whole: isize::from(value >> shift),
            phase: usize::from(fraction) << usize::from(chroma && step == 1),
        }
    }
}

/// Translate and clip only after adding the tap position. Clipping the
/// block origin first would change the samples that straddle an edge.
fn filter<S: Sample, const N: usize>(
    plane: Plane<'_, S>,
    part: Part,
    axes: [Axis; 2],
    filters: &[[i32; N]],
    extra: u8,
    rows: &mut [i32],
    out: &mut [i32],
) {
    let [dx, dy] = axes;
    let Part { x, y, w, h } = part;
    let margin = N / 2 - 1;
    let top = if dy.phase == 0 { 0 } else { margin };
    let height = if dy.phase == 0 { h } else { h + N - 1 };
    let start_y = dy.whole - isize::try_from(top).expect("filter margin");
    let horizontal = if dy.phase == 0 { &mut *out } else { &mut *rows };
    for j in 0..height {
        let row = plane.row(
            (y + j)
                .saturating_add_signed(start_y)
                .min(plane.height() - 1),
        );
        let dst = &mut horizontal[j * w..(j + 1) * w];
        if dx.phase == 0 {
            for (i, v) in dst.iter_mut().enumerate() {
                let column = (x + i).saturating_add_signed(dx.whole).min(row.len() - 1);
                *v = i32::from(Into::<u16>::into(row[column])) << extra;
            }
        } else {
            let coefficients = &filters[dx.phase - 1];
            let offset = dx.whole - isize::try_from(margin).expect("filter margin");
            for (i, v) in dst.iter_mut().enumerate() {
                let mut sum = 0;
                for (k, &tap) in coefficients.iter().enumerate() {
                    let column = (x + i + k).saturating_add_signed(offset).min(row.len() - 1);
                    sum += tap * i32::from(Into::<u16>::into(row[column]));
                }
                *v = sum >> (6 - extra);
            }
        }
    }
    if dy.phase != 0 {
        let coefficients = &filters[dy.phase - 1];
        for (i, v) in out[..w * h].iter_mut().enumerate() {
            let mut sum = 0;
            for (k, &tap) in coefficients.iter().enumerate() {
                sum += tap * rows[i + k * w];
            }
            *v = sum >> 6;
        }
    }
}

impl<S: Sample> Trees<'_, '_, '_, S> {
    pub(super) fn predict(&mut self, area: Part, prediction: &Prediction, motion: Motion) {
        let s = self.sets.sequence;
        let scratch = &mut self.scratch.samples;
        let bi = motion.iter().all(Option::is_some);
        for c in 0..s.layout.planes() {
            let depth = self.frame.format().bits(c);
            let (sx, sy) = s.layout.step(c);
            let (sx, sy) = (sx as usize, sy as usize);
            let part = Part {
                x: area.x / sx,
                y: area.y / sy,
                w: area.w / sx,
                h: area.h / sy,
            };
            let extra = 14u8.saturating_sub(depth).max(2);
            for row in (0..part.h).step_by(BAND) {
                let part = Part {
                    y: part.y + row,
                    h: (part.h - row).min(BAND),
                    ..part
                };
                let mut factors = [0; 2];
                let mut offset = 0;
                let mut shift = extra;
                for (list, entry) in motion.into_iter().enumerate() {
                    let Some(vector) = entry else {
                        continue;
                    };
                    let axes = [
                        Axis::new(vector.mv[0], sx, c != 0),
                        Axis::new(vector.mv[1], sy, c != 0),
                    ];
                    let picture = &self.lists.pictures[usize::from(vector.slot)].shown.picture;
                    let out = &mut scratch.lists[list];
                    match picture {
                        Picture::Eight(f) => {
                            interpolate(f.stored(c), part, axes, c, extra, &mut scratch.rows, out);
                        }
                        Picture::Sixteen(f) => {
                            interpolate(f.stored(c), part, axes, c, extra, &mut scratch.rows, out);
                        }
                    }
                    if let Some(weights) = &prediction.weights {
                        let entry = weights.lists[list][usize::from(vector.index)][c];
                        factors[list] = i32::from(entry.factor);
                        offset += i32::from(entry.offset);
                        shift = extra + weights.denominators[usize::from(c != 0)];
                    } else {
                        factors[list] = 1;
                    }
                }
                if !s.range.is_some_and(|r| r.high_precision_offsets) {
                    offset <<= depth - 8;
                }

                // For two predictions the offsets are averaged with the two
                // weighted sums in a single rounding step (8-277).
                let bias = if bi {
                    (offset + 1) << shift
                } else {
                    (offset << shift) + (1 << (shift - 1))
                };
                let shift = shift + u8::from(bi);
                let limit = (1 << depth) - 1;
                let plane = self.frame.stored_mut(c);
                let stride = plane.stride();
                let data = plane.into_samples();
                let [a, b] = &scratch.lists;
                for j in 0..part.h {
                    let start = (part.y + j) * stride + part.x;
                    for (i, v) in data[start..start + part.w].iter_mut().enumerate() {
                        let pos = j * part.w + i;
                        let sum = factors[0] * a[pos] + factors[1] * b[pos] + bias;
                        *v = sample((sum >> shift).clamp(0, limit).cast_unsigned());
                    }
                }
            }
        }
    }
}

fn interpolate<S: Sample>(
    plane: Plane<'_, S>,
    part: Part,
    axes: [Axis; 2],
    c: usize,
    extra: u8,
    rows: &mut [i32],
    out: &mut [i32],
) {
    if c == 0 {
        filter(plane, part, axes, &LUMA, extra, rows, out);
    } else {
        filter(plane, part, axes, &CHROMA, extra, rows, out);
    }
}
