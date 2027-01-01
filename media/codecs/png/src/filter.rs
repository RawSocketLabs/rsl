//! Turns rows into differences from what is next to each byte, and back: section 9.

use alloc::vec;
use alloc::vec::Vec;
use core::mem;

/// How the bytes of a row are guessed. Only what is left of them is stored.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Filter {
    /// Not at all.
    None,

    /// As the byte on the left.
    Sub,

    /// As the byte above.
    Up,

    /// As the mean of both.
    Average,

    /// As that of the bytes on the left, above and above on the left which is the closest to what a plane through them
    /// would have.
    Paeth,
}

/// Bytes around those that are guessed. All slices are of the same length.
#[derive(Clone, Copy)]
struct Around<'a> {
    /// What is on the left of each.
    left: &'a [u8],

    /// What is above.
    above: &'a [u8],

    /// What is on the left of that.
    corner: &'a [u8],
}

/// Rows of an image, on their way to being filtered.
///
/// Each has as many zeros in front as a pixel has bytes, because that is what the first pixel has on its left.
#[derive(Debug)]
pub(crate) struct Rows {
    /// How many bytes a pixel has.
    step: usize,

    /// The row before.
    above: Vec<u8>,

    /// The row to be filtered.
    row: Vec<u8>,

    /// The best one so far: the number of its filter and the bytes.
    best: Vec<u8>,

    /// The same for the last one that was tried.
    tried: Vec<u8>,
}

impl Filter {
    /// All of them, in the order of their numbers.
    const ALL: [Self; 5] = [Self::None, Self::Sub, Self::Up, Self::Average, Self::Paeth];

    /// Writes what is left of each byte.
    fn apply(self, row: &[u8], around: Around<'_>, output: &mut [u8]) {
        let Around {
            left,
            above,
            corner,
        } = around;
        match self {
            Self::None => output.copy_from_slice(row),
            Self::Sub => subtract(row, left, output),
            Self::Up => subtract(row, above, output),
            Self::Average => {
                let around = left.iter().zip(above);
                for ((output, &byte), (&left, &above)) in output.iter_mut().zip(row).zip(around) {
                    *output = byte.wrapping_sub(left.midpoint(above));
                }
            }
            Self::Paeth => {
                let around = left.iter().zip(above).zip(corner);
                for ((output, &byte), ((&left, &above), &corner)) in
                    output.iter_mut().zip(row).zip(around)
                {
                    *output = byte.wrapping_sub(closest(left, above, corner));
                }
            }
        }
    }

    /// The one with this number.
    pub(crate) fn numbered(number: u8) -> Option<Self> {
        Self::ALL.get(usize::from(number)).copied()
    }

    /// Turns what is left of each byte back into it. Pixels have `step` bytes, and `above` is as long as the row.
    pub(crate) fn undo(self, row: &mut [u8], above: &[u8], step: usize) {
        match step {
            1 => self.undo_pixels::<1>(row, above),
            2 => self.undo_pixels::<2>(row, above),
            3 => self.undo_pixels::<3>(row, above),
            4 => self.undo_pixels::<4>(row, above),
            6 => self.undo_pixels::<6>(row, above),
            8 => self.undo_pixels::<8>(row, above),
            _ => unreachable!("invariant: no pixel has {step} bytes"),
        }
    }

    /// The same for pixels of `STEP` bytes.
    fn undo_pixels<const STEP: usize>(self, row: &mut [u8], above: &[u8]) {
        let (pixels, _) = row.as_chunks_mut::<STEP>();
        let (aboves, _) = above.as_chunks::<STEP>();
        let mut left = [0; STEP];
        match self {
            Self::None => {}
            Self::Sub => {
                for pixel in pixels {
                    for (byte, &left) in pixel.iter_mut().zip(&left) {
                        *byte = byte.wrapping_add(left);
                    }
                    left = *pixel;
                }
            }
            Self::Up => {
                for (byte, &above) in row.iter_mut().zip(above) {
                    *byte = byte.wrapping_add(above);
                }
            }
            Self::Average => {
                for (pixel, above) in pixels.iter_mut().zip(aboves) {
                    for (byte, (&left, &above)) in pixel.iter_mut().zip(left.iter().zip(above)) {
                        *byte = byte.wrapping_add(left.midpoint(above));
                    }
                    left = *pixel;
                }
            }
            Self::Paeth => {
                let mut corner = [0; STEP];
                for (pixel, above) in pixels.iter_mut().zip(aboves) {
                    for index in 0..STEP {
                        let guess = closest(left[index], above[index], corner[index]);
                        pixel[index] = pixel[index].wrapping_add(guess);
                    }
                    left = *pixel;
                    corner = *above;
                }
            }
        }
    }
}

impl Rows {
    /// For rows of `width` pixels that have `step` bytes each.
    pub(crate) fn new(width: usize, step: usize) -> Self {
        let bytes = width * step;
        Self {
            step,
            above: vec![0; step + bytes],
            row: vec![0; step + bytes],
            best: vec![0; 1 + bytes],
            tried: vec![0; 1 + bytes],
        }
    }

    /// Where the next row has to be put.
    pub(crate) fn next(&mut self) -> &mut [u8] {
        &mut self.row[self.step..]
    }

    /// Filters that row, in the way that leaves the smallest numbers: section 12.7. The first byte says which it is.
    pub(crate) fn filtered(&mut self) -> &[u8] {
        let row = &self.row[self.step..];
        let around = Around {
            left: &self.row[..row.len()],
            above: &self.above[self.step..],
            corner: &self.above[..row.len()],
        };
        let mut least = u64::MAX;
        for (number, filter) in (0..).zip(Filter::ALL) {
            self.tried[0] = number;
            let output = &mut self.tried[1..];
            filter.apply(row, around, output);
            let size = size(output);
            if size < least {
                least = size;
                mem::swap(&mut self.best, &mut self.tried);
            }
        }
        mem::swap(&mut self.above, &mut self.row);
        &self.best
    }
}

/// Subtracts each of `others` from the one in `row`.
fn subtract(row: &[u8], others: &[u8], output: &mut [u8]) {
    for ((output, &byte), &other) in output.iter_mut().zip(row).zip(others) {
        *output = byte.wrapping_sub(other);
    }
}

/// The predictor of section 9.4.
#[inline]
fn closest(left: u8, above: u8, corner: u8) -> u8 {
    let [a, b, c] = [left, above, corner].map(i16::from);
    let to_left = (b - c).abs();
    let to_above = (a - c).abs();
    let to_corner = (a + b - 2 * c).abs();
    let other = if to_above <= to_corner { above } else { corner };
    if to_left <= to_above && to_left <= to_corner {
        left
    } else {
        other
    }
}

/// The sum of all bytes, without their signs.
fn size(bytes: &[u8]) -> u64 {
    // Sums of 32 bits are faster, and hold as many bytes as this.
    let sums = bytes.chunks(1 << 24).map(|bytes| {
        let sizes = bytes.iter().map(|byte| byte.cast_signed().unsigned_abs());
        sizes.map(u32::from).sum::<u32>()
    });
    sums.map(u64::from).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows that one filter leaves only zeros of, or fewer than the others do.
    #[test]
    fn the_best_filter_is_chosen() {
        let mut state = 1_u8;
        let noise = [0; 60].map(|_: u8| {
            state = state.wrapping_mul(77).wrapping_add(51);
            state
        });
        let mut means = [0; 60];
        for index in 0..60_usize {
            let left = index.checked_sub(3).map_or(0, |left| means[left]);
            means[index] = u8::midpoint(left, noise[index]);
        }
        let mut halves = noise;
        halves[30..].fill(200);
        let mut slope = [100; 60];
        for (index, pixel) in (0..).zip(slope.as_chunks_mut::<3>().0) {
            pixel.fill(100 - index);
        }
        for (above, row, number) in [
            (noise, [0; 60], 0),
            (noise, [100; 60], 1),
            // Steps of -1 are small ones, too.
            ([0; 60], slope, 1),
            (noise, noise, 2),
            (noise, means, 3),
            // What is above is the best guess first, and then what is on the left.
            (
                [&noise[..30], &[50; 30]].concat().try_into().expect("60"),
                halves,
                4,
            ),
            // If it makes no difference, it is the first one.
            ([0; 60], [0; 60], 0),
        ] {
            let mut rows = Rows::new(20, 3);
            rows.next().copy_from_slice(&above);
            rows.filtered();
            rows.next().copy_from_slice(&row);
            assert_eq!(rows.filtered()[0], number);
        }
    }
}
