//! Interpolation and scaling for a translated block (sections 7.11.3.2 to 7.11.3.4).

use core::ops::{BitAnd, Shr};

use media_picture::Plane;

use super::Pixel;
use super::around::Place;
use super::motion::{Motion, Vector};
use super::tables::SUBPEL;
use crate::{Filter, Frame, Size};

/// Rounding after each pass. A pair retains extra fractional bits until its predictions are combined.
#[derive(Clone, Copy)]
pub(super) struct Rounding {
    /// Fractional bits removed after the horizontal pass.
    pub(super) across: u32,

    /// Fractional bits removed after the vertical pass.
    pub(super) down: u32,

    /// Bits remaining until compound prediction is complete.
    pub(super) after: u32,
}

impl Rounding {
    pub(super) fn new(bits: u8, pair: bool) -> Self {
        let across = if bits == 12 { 5 } else { 3 };
        let down = if pair { 7 } else { 14 - across };
        Self {
            across,
            down,
            after: 14 - across - down,
        }
    }
}

/// Rounds a signed sample to the nearest integer, ties toward positive infinity (`Round2`).
pub(super) fn round(value: i32, bits: u32) -> i32 {
    (value + (1 << (bits - 1))).shr(bits)
}

/// Reference samples per current sample, with 14 fractional bits (`xScale`, `yScale`).
fn scale(current: u32, reference: u32) -> i32 {
    ((reference * 16384 + current / 2) / current).cast_signed()
}

pub(super) fn is_scaled(size: &Size, from: &Size) -> bool {
    scale(size.coded_width, from.width) != 16384 || scale(size.height, from.height) != 16384
}

/// Visible dimensions are at most 65536 samples. A final partial block can extend into the padding.
pub(super) fn coordinate(sample: usize) -> i32 {
    i32::try_from(sample).expect("a padded AV1 plane coordinate fits in i32")
}

/// One axis of the sampling grid in units of 1/1024 sample.
struct Axis {
    /// Center of the first output sample in the reference.
    start: i32,

    /// Distance between successive centers.
    step: i32,

    /// Interpolation kernels for all 16 sub-sample offsets on this axis.
    filters: &'static [[i16; 8]; 16],
}

impl Axis {
    fn new(
        at: usize,
        movement: i16,
        sampling: u32,
        scale: i32,
        filter: Filter,
        size: usize,
    ) -> Self {
        let kernel = match filter {
            Filter::Normal | Filter::Sharp if size <= 4 => 4,
            Filter::Smooth if size <= 4 => 5,
            _ => filter as usize,
        };
        let origin =
            i64::from(coordinate(at)) * 16 + 2 * i64::from(movement) / i64::from(sampling) + 8;
        let base = origin * i64::from(scale) - 8 * 16384;
        let start = i32::try_from(base.signum() * ((base.abs() + 128) / 256) + 32)
            .expect("a scaled AV1 position fits in signed 22.10");
        Self {
            start,
            step: (scale + 8) / 16,
            filters: &SUBPEL[kernel],
        }
    }

    fn at(&self, offset: usize) -> (i32, &'static [i16; 8]) {
        let position = self.start + self.step * coordinate(offset);
        let phase = position.shr(6_u32).bitand(15).cast_unsigned() as usize;
        (position.shr(10_u32), &self.filters[phase])
    }

    fn whole(&self) -> bool {
        self.step == 1024 && self.start.bitand(1023) < 64
    }

    /// Extends the boundary samples of the visible plane, never the padding of the stored picture.
    fn horizontal<S: Pixel>(&self, source: &[S], bits: u32, output: &mut [i32]) {
        let last = coordinate(source.len() - 1);
        if self.whole() {
            let start = self.start.shr(10_u32);
            for (index, to) in (start..).zip(output) {
                let at = index.clamp(0, last).cast_unsigned() as usize;
                *to = source[at].value() * (128_i32.shr(bits));
            }
            return;
        }
        for (i, to) in output.iter_mut().enumerate() {
            let (center, weights) = self.at(i);
            let first = center - 3;
            let mut sum = 0;
            if first >= 0 && first + 7 <= last {
                let row = &source[first.cast_unsigned() as usize..][..8];
                for (&sample, &weight) in row.iter().zip(weights) {
                    sum += sample.value() * i32::from(weight);
                }
            } else {
                for (index, &weight) in (first..).zip(weights) {
                    sum += source[index.clamp(0, last).cast_unsigned() as usize].value()
                        * i32::from(weight);
                }
            }
            *to = round(sum, bits);
        }
    }
}

/// Geometry and precision of a single prediction. A shared color block can have several of these.
#[derive(Clone, Copy)]
pub(super) struct Region {
    /// Index in the decoded picture, starting at zero for luma.
    pub(super) plane: usize,

    /// Destination rectangle in this plane's samples.
    pub(super) at: Place,

    /// Precision to keep in the interpolation buffers.
    pub(super) rounding: Rounding,
}

impl Region {
    /// Separable filtering with only the eight source rows needed by the current output row.
    pub(super) fn translate<S: Pixel>(
        self,
        frame: &Frame,
        from: &Size,
        samples: Plane<'_, S>,
        motion: Motion,
        vector: Vector,
        output: &mut [i32],
    ) {
        let Place {
            column,
            row,
            width,
            height,
        } = self.at;
        let (dx, dy) = frame.sequence.layout.step(self.plane);
        let x = Axis::new(
            column,
            vector.column,
            dx,
            scale(frame.size.coded_width, from.width),
            motion.filters[1],
            width,
        );
        let y = Axis::new(
            row,
            vector.row,
            dy,
            scale(frame.size.height, from.height),
            motion.filters[0],
            height,
        );
        self.filter(samples, &x, &y, output);
    }

    /// Regular interpolation on an unscaled 4:2:0 reference. The encoder
    /// uses the decoder's two rounding steps for half-sample chroma.
    pub(super) fn unscaled(self, samples: Plane<'_, u8>, vector: Vector, output: &mut [i32]) {
        let sampling = if self.plane == 0 { 1 } else { 2 };
        let x = Axis::new(
            self.at.column,
            vector.column,
            sampling,
            16384,
            Filter::Normal,
            self.at.width,
        );
        let y = Axis::new(
            self.at.row,
            vector.row,
            sampling,
            16384,
            Filter::Normal,
            self.at.height,
        );
        self.filter(samples, &x, &y, output);
    }

    fn filter<S: Pixel>(self, samples: Plane<'_, S>, x: &Axis, y: &Axis, output: &mut [i32]) {
        let Place { width, height, .. } = self.at;
        let last = coordinate(samples.height() - 1);
        let r = self.rounding;
        if x.whole() && y.whole() {
            let left = x.start.shr(10_u32);
            let right = coordinate(samples.width() - 1);
            let top = y.start.shr(10_u32);
            for (index, to) in (top..).zip(output.chunks_exact_mut(width).take(height)) {
                let source = samples.row(index.clamp(0, last).cast_unsigned() as usize);
                for (col, sample) in (left..).zip(to) {
                    *sample = source[col.clamp(0, right).cast_unsigned() as usize].value()
                        * (1 << r.after);
                }
            }
            return;
        }
        let mut rows = [[0_i32; 128]; 8];
        let mut next = y.start.shr(10_u32) - 3;
        for (index, to) in output.chunks_exact_mut(width).take(height).enumerate() {
            let (center, weights) = y.at(index);
            while next <= center + 4 {
                let input = samples.row(next.clamp(0, last).cast_unsigned() as usize);
                let line = &mut rows[next.rem_euclid(8) as usize][..width];
                x.horizontal(input, r.across, line);
                next += 1;
            }
            to.fill(0);
            for (line, &weight) in (center - 3..).zip(weights) {
                if weight == 0 {
                    continue;
                }
                let row = &rows[line.rem_euclid(8) as usize];
                for (sample, &value) in to.iter_mut().zip(row) {
                    *sample += value * i32::from(weight);
                }
            }
            for sample in to {
                *sample = round(*sample, r.down);
            }
        }
    }
}
