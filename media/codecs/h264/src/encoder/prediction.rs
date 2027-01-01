//! Intra prediction from the already reconstructed samples above and to the left.

use core::array;
use media_picture::Frame;

use super::transform::Frequencies;
use crate::decoder::canvas::Canvas;
use crate::decoder::predict::{Mode, Sides};

/// The position of one macroblock in units of macroblocks.
#[derive(Clone, Copy)]
pub(super) struct Place {
    pub(super) x: usize,
    pub(super) y: usize,
}

/// Visible input, extended to the nearest macroblock boundary.
pub(super) struct Samples {
    pub(super) luma: [u8; 256],
    pub(super) color: [[u8; 64]; 2],
}

/// Prediction modes in the numbering of tables 7-11 and 8-5.
pub(super) struct Modes {
    /// Sum of absolute errors across the three planes.
    pub(super) error: u32,

    pub(super) luma: u8,
    pub(super) color: u8,
}

impl Place {
    pub(super) fn canvas(self, frame: &mut Frame<u8>, plane: usize) -> (Canvas<'_, u8>, usize) {
        let size = if plane == 0 { 16 } else { 8 };
        let stored = frame.stored_mut(plane);
        let stride = stored.stride();
        let at = (self.y * stride + self.x) * size;
        (
            Canvas {
                samples: stored.into_samples(),
                stride,
                most: 255,
            },
            at,
        )
    }

    fn plane<const N: usize>(self, input: &Frame<u8>, index: usize) -> [u8; N] {
        let size = if index == 0 { 16 } else { 8 };
        let plane = input.plane(index);
        let start = self.x * size;
        let available = (plane.width() - start).min(size);
        let mut samples = [0; N];
        for (y, row) in samples.chunks_exact_mut(size).enumerate() {
            let line = plane.row((self.y * size + y).min(plane.height() - 1));
            let shown = &line[start..][..available];
            row[..available].copy_from_slice(shown);
            row[available..].fill(shown[available - 1]);
        }
        samples
    }

    pub(super) fn samples(self, input: &Frame<u8>) -> Samples {
        Samples {
            luma: self.plane(input, 0),
            color: [self.plane(input, 1), self.plane(input, 2)],
        }
    }

    fn sides(self) -> Sides {
        Sides {
            left: self.x != 0,
            above: self.y != 0,
            corner: self.x != 0 && self.y != 0,
            right: false,
        }
    }

    /// Try the same predictors that the decoder uses. A missing neighbor
    /// rules out a mode before it can change any samples.
    fn predict(
        self,
        frame: &mut Frame<u8>,
        plane: usize,
        mode: u8,
        original: &[u8],
    ) -> Option<u32> {
        let (mut canvas, at) = self.canvas(frame, plane);
        let sides = self.sides();
        let size = if plane == 0 {
            canvas
                .predict_sixteen(at, Mode::of_luma(mode), sides)
                .ok()?;
            16
        } else {
            canvas
                .predict_color(at, Mode::of_color(mode), 8, sides, [sides.left; 2])
                .ok()?;
            8
        };
        let rows = canvas.samples[at..].chunks(canvas.stride);
        let mut error = 0;
        for (prediction, input) in rows.zip(original.chunks_exact(size)) {
            for (&a, &b) in prediction.iter().zip(input) {
                error += u32::from(a.abs_diff(b));
            }
        }
        Some(error)
    }
}

impl Samples {
    /// Use the smallest sum of absolute differences. The two colors
    /// share a mode, so compare their total error.
    pub(super) fn intra(&self, place: Place, frame: &mut Frame<u8>) -> Modes {
        let mut luma = (u32::MAX, 2);
        let mut color = (u32::MAX, 0);
        for mode in 0..4 {
            if let Some(error) = place.predict(frame, 0, mode, &self.luma) {
                luma = luma.min((error, mode));
            }
            if let Some(blue) = place.predict(frame, 1, mode, &self.color[0])
                && let Some(red) = place.predict(frame, 2, mode, &self.color[1])
            {
                color = color.min((blue + red, mode));
            }
        }
        let _ = place.predict(frame, 0, luma.1, &self.luma);
        for (i, plane) in self.color.iter().enumerate() {
            let _ = place.predict(frame, i + 1, color.1, plane);
        }
        Modes {
            error: luma.0 + color.0,
            luma: luma.1,
            color: color.1,
        }
    }

    /// Transform the error of each 4x4 block before choosing its quantizer.
    pub(super) fn differences(&self, place: Place, frame: &Frame<u8>) -> Frequencies {
        let luma = Self::blocks(place, frame, 0, &self.luma);
        let color = array::from_fn(|i| Self::blocks(place, frame, i + 1, &self.color[i]));
        Frequencies { luma, color }
    }

    fn blocks<const N: usize>(
        place: Place,
        frame: &Frame<u8>,
        index: usize,
        original: &[u8],
    ) -> [[i32; 16]; N] {
        let size = if index == 0 { 16 } else { 8 };
        let width = size / 4;
        let predicted = frame.stored(index);
        array::from_fn(|i| {
            let x = (i % width) * 4;
            let y = (i / width) * 4;
            let mut block = [0; 16];
            for row in 0..4 {
                let input = &original[(y + row) * size + x..][..4];
                let line = predicted.row(place.y * size + y + row);
                let guess = &line[place.x * size + x..][..4];
                for col in 0..4 {
                    block[row * 4 + col] = i32::from(input[col]) - i32::from(guess[col]);
                }
            }
            Frequencies::transform(block)
        })
    }
}
