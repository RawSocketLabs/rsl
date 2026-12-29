//! Turns pixels into the planes of a file (ITU-T T.871, clause 7).

use alloc::vec;
use alloc::vec::Vec;
use core::array;

use media_picture::{Plane, Sample};

use crate::transform::Block;

/// Rows of blocks of an image, as many as are written together.
///
/// Its planes are brightness and two of color, or only brightness. Samples go from -128 to 127.
#[derive(Clone, Debug)]
pub(crate) struct Strip {
    /// How many pixels share a sample of color, across and down: 1 or 2.
    step: usize,

    /// How many samples a row of the first plane has.
    width: usize,

    /// Each plane's samples, with none between its rows.
    planes: Vec<Vec<i32>>,

    /// One row of red, green and blue, or of gray.
    pixels: Vec<Vec<i32>>,

    /// The sums of the pixels that share a sample of color, for a row of those.
    sums: [Vec<i32>; 3],
}

impl Strip {
    /// Room for images that are this wide, and have as many planes. The last blocks are whole ones.
    pub(crate) fn new(width: usize, planes: usize, step: usize) -> Self {
        let width = width.next_multiple_of(8 * step);
        let across = width / step;
        let size = |plane: usize| {
            if plane == 0 {
                8 * step * width
            } else {
                8 * across
            }
        };
        Self {
            step,
            width,
            planes: (0..planes).map(|plane| vec![0; size(plane)]).collect(),
            pixels: vec![vec![0; width]; planes],
            sums: array::from_fn(|_| vec![0; across]),
        }
    }

    /// How many samples a row of the first plane has.
    pub(crate) const fn width(&self) -> usize {
        self.width
    }

    /// Takes the pixels from row `top` on. Beyond the image, its last row and column go on.
    pub(crate) fn fill<S: Sample>(&mut self, image: &[Plane<'_, S>], top: usize) {
        for y in 0..8 * self.step {
            for (pixels, plane) in self.pixels.iter_mut().zip(image) {
                let row = plane.row((top + y).min(plane.height() - 1));
                let last = row.last().copied().unwrap_or_default();
                let samples = row.iter().copied().chain(core::iter::repeat(last));
                for (pixel, sample) in pixels.iter_mut().zip(samples) {
                    // A frame of `u16` with 8 bits could still hold more, which would make numbers without a code.
                    let sample: u16 = sample.into();
                    *pixel = sample.min(255).into();
                }
            }
            self.convert(y);
        }
    }

    /// Makes row `y` of the first plane of a row of pixels, and what they are of the others.
    fn convert(&mut self, y: usize) {
        let [brightness, colors @ ..] = &mut self.planes[..] else {
            return;
        };
        let brightness = &mut brightness[y * self.width..][..self.width];
        let ([red, green, blue], [cb, cr]) = (&self.pixels[..], colors) else {
            for (sample, gray) in brightness.iter_mut().zip(&self.pixels[0]) {
                *sample = gray - 128;
            }
            return;
        };
        let pixels = red.iter().zip(green).zip(blue);
        for (sample, ((r, g), b)) in brightness.iter_mut().zip(pixels) {
            *sample = (299 * r + 587 * g + 114 * b + 500) / 1000 - 128;
        }

        if y.is_multiple_of(self.step) {
            self.sums.iter_mut().for_each(|sums| sums.fill(0));
        }
        for (sums, pixels) in self.sums.iter_mut().zip(&self.pixels) {
            for (sum, pixels) in sums.iter_mut().zip(pixels.chunks_exact(self.step)) {
                *sum += pixels.iter().sum::<i32>();
            }
        }
        if (y + 1).is_multiple_of(self.step) {
            let across = self.width / self.step;
            let start = y / self.step * across;
            let count = i32::try_from(self.step * self.step).unwrap_or(1);
            let [red, green, blue] = &self.sums;
            let sums = red.iter().zip(green).zip(blue);
            let samples = cb[start..].iter_mut().zip(&mut cr[start..]);
            for ((cb, cr), ((r, g), b)) in samples.zip(sums) {
                *cb = color(-299 * r - 587 * g + 886 * b, 1772 * count);
                *cr = color(701 * r - 587 * g - 114 * b, 1402 * count);
            }
        }
    }

    /// A block of a plane, `left` and `top` samples from its first one.
    pub(crate) fn block(&self, plane: usize, left: usize, top: usize) -> Block {
        let width = if plane == 0 {
            self.width
        } else {
            self.width / self.step
        };
        let samples = &self.planes[plane][top * width + left..];
        array::from_fn(|y| array::from_fn(|x| samples[y * width + x]))
    }
}

/// A sample of color: `sum / divisor`, to the nearest one.
///
/// The standard rounds upwards from the middle between two, which is where pure colors are. The lower one is as near, but
/// it is the one that pure yellow and cyan come back from exactly, and never more than there is.
const fn color(sum: i32, divisor: i32) -> i32 {
    // It is never negative this way, so that the division rounds down. All divisors are even.
    (sum + divisor / 2 - 1 + 128 * divisor) / divisor - 128
}
