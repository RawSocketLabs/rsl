//! Restores detail one stripe at a time (section 7.17). Each stripe reads its neighbors as they were before CDEF.

use alloc::vec::Vec;
use core::ops::{Range, Shl, Shr};

use media_picture::Frame as Canvas;

use super::widen::Widener;
use crate::tile::restoration::{Unit, Units};
use crate::tile::{Pixel, buffer};
use crate::{Error, Frame};

/// Both filters reach up to three samples past a stripe on each side.
const BORDER: usize = 3;

/// The widest part of a stripe filtered at once.
pub(super) const RUN: usize = 64;

/// Restoration stripes of one plane. All dimensions are in samples of this plane after widening.
#[derive(Debug)]
pub(super) struct Stripes<S> {
    /// Visible samples per row of the widened plane.
    width: usize,

    /// Visible rows of this plane.
    height: usize,

    /// Distance between stripe boundaries.
    step: usize,

    /// How much higher those boundaries are than multiples of `step`.
    offset: usize,

    /// Two rows on each side of every internal boundary, before CDEF.
    kept: Vec<S>,
}

impl<S: Pixel> Stripes<S> {
    /// Reserves the boundary rows of a plane.
    pub(super) fn new(frame: &Frame, plane: usize, left: &mut u64) -> Result<Self, Error> {
        let (x, y) = frame.sequence.layout.step(plane);
        let width = frame.size.width.div_ceil(x) as usize;
        let height = frame.size.height.div_ceil(y) as usize;
        let step = 64 / y as usize;
        let offset = 8 / y as usize;
        let boundaries = (height - 1 + offset) / step;
        Ok(Self {
            width,
            height,
            step,
            offset,
            kept: buffer(4 * boundaries * width, S::default(), left)?,
        })
    }

    /// Samples for one stripe and its borders.
    pub(super) fn scratch(&self) -> usize {
        (self.width + 2 * BORDER) * (self.step.min(self.height) + 2 * BORDER)
    }

    /// Saves the rows either side of a boundary, upscaling just those rows if needed.
    pub(super) fn keep(&mut self, picture: &Canvas<S>, plane: usize, widener: Option<&Widener>) {
        let samples = picture.stored(plane);
        for (index, to) in self.kept.chunks_exact_mut(self.width).enumerate() {
            let boundary = (index / 4 + 1) * self.step - self.offset;
            let row = (boundary - 2 + index % 4).min(self.height - 1);
            let from = samples.row(row);
            if let Some(widener) = widener {
                widener.widen_row(from, to);
            } else {
                to.copy_from_slice(&from[..self.width]);
            }
        }
    }

    /// Reads a stripe with its borders before writing any of it back. Clamp at the picture edge first: only a
    /// neighbor that is still outside the stripe comes from before CDEF (section 7.17.6).
    fn load(&self, rows: Range<usize>, samples: &[S], stride: usize, scratch: &mut [S]) {
        let boundary = (rows.start + self.offset) / self.step;
        let saved = |row: usize| &self.kept[row * self.width..][..self.width];
        let across = self.width + 2 * BORDER;
        let target = scratch
            .chunks_exact_mut(across)
            .take(rows.len() + 2 * BORDER);
        for (index, row) in target.enumerate() {
            let y = (rows.start + index)
                .saturating_sub(BORDER)
                .min(self.height - 1);
            let from = if y < rows.start {
                saved(4 * (boundary - 1) + 2 - (rows.start - y).min(2))
            } else if y >= rows.end {
                saved(4 * boundary + 2 + (y - rows.end).min(1))
            } else {
                &samples[y * stride..][..self.width]
            };
            row[..BORDER].fill(from[0]);
            row[BORDER..][..self.width].copy_from_slice(from);
            row[BORDER + self.width..].fill(from[self.width - 1]);
        }
    }

    /// Restores a plane. Boundaries of restoration units always fall on stripe boundaries.
    pub(super) fn restore(
        &self,
        picture: &mut Canvas<S>,
        plane: usize,
        units: &Units,
        scratch: &mut [S],
    ) {
        let bits = u32::from(picture.format().bits(plane));
        let output = picture.stored_mut(plane);
        let stride = output.stride();
        let output = output.into_samples();
        let mut top = 0;
        while top < self.height {
            let end = if top == 0 {
                self.step - self.offset
            } else {
                top + self.step
            };
            let end = end.min(self.height);
            self.load(top..end, output, stride, scratch);
            for (columns, filter) in units.in_row(top + self.offset, self.width) {
                for x in columns.clone().step_by(RUN) {
                    let mut part = Part {
                        source: &scratch[x..],
                        across: self.width + 2 * BORDER,
                        output: &mut output[top * stride + x..],
                        stride,
                        width: (columns.end - x).min(RUN),
                        height: end - top,
                        bits,
                    };
                    match filter {
                        Unit::Wiener(taps) => part.wiener(taps),
                        Unit::SelfGuided { set, weights } => part.guided(set, weights),
                    }
                }
            }
            top = end;
        }
    }
}

/// The part of a stripe to which one filter applies, at most 64 samples across and down.
pub(super) struct Part<'a, S> {
    /// Original samples, starting three rows above and three columns to the left of the output.
    pub(super) source: &'a [S],

    /// Distance between two rows of the source.
    pub(super) across: usize,

    /// Restored samples, starting at the top left of this part.
    pub(super) output: &'a mut [S],

    /// Distance between two rows of output.
    pub(super) stride: usize,

    /// Samples across in this part of the stripe.
    pub(super) width: usize,

    /// Rows in this stripe.
    pub(super) height: usize,

    /// Sample depth before and after filtering.
    pub(super) bits: u32,
}

/// One pass of a symmetric seven-tap filter. The weights always add up to 128 (section 7.17.5).
fn weighted([a, b, c]: [i32; 3], line: [i32; 7]) -> i32 {
    let middle = 128 - 2 * (a + b + c);
    (line[0] + line[6]) * a + (line[1] + line[5]) * b + (line[2] + line[4]) * c + line[3] * middle
}

impl<S: Pixel> Part<'_, S> {
    /// Applies the horizontal coefficients first, then the vertical ones (sections 7.11.3.2 and 7.17.4).
    fn wiener(&mut self, taps: [[i8; 3]; 2]) {
        let [vertical, horizontal] = taps.map(|axis| axis.map(i32::from));
        let first = if self.bits == 12 { 5_u32 } else { 3 };
        let second = 14 - first;
        let offset = 1_i32.shl(self.bits + 6 - first);
        let most = 1_i32.shl(self.bits) - 1;
        let mut middle = [[0; RUN]; 7];
        let rows = self
            .source
            .chunks(self.across)
            .take(self.height + 2 * BORDER);
        for (index, row) in rows.enumerate() {
            let to = &mut middle[index % 7];
            for (x, dest) in to[..self.width].iter_mut().enumerate() {
                let sum = weighted(horizontal, core::array::from_fn(|at| row[x + at].value()));
                let value = (sum + 1_i32.shl(first - 1)).shr(first);
                *dest = value.clamp(-offset, 3 * offset - 1);
            }

            // As soon as all seven rows are available, the oldest one can be used for the last time.
            let Some(y) = index.checked_sub(6) else {
                continue;
            };
            let to = &mut self.output[y * self.stride..][..self.width];
            for (x, dest) in to.iter_mut().enumerate() {
                let sum = weighted(vertical, core::array::from_fn(|at| middle[(y + at) % 7][x]));
                let value = (sum + 1_i32.shl(second - 1)).shr(second);
                *dest = S::of(value.clamp(0, most));
            }
        }
    }
}
