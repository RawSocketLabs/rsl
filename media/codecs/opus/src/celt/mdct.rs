//! The MDCT and its inverse (RFC 6716 sections 4.3.7 and 5.3.2).
//!
//! A block of N coefficients gives 2 N samples, of which half overlap with the block before, and half with that after
//! it. Where two do, a window makes the first fade out and the second fade in, but only for [`OVERLAP`] samples in the
//! middle, whatever N is.
//!
//! Half of the samples of a block are the other half mirrored, so only N of them have to be computed. That takes a
//! Fourier transform of N/2 complex numbers, with a turn of each before and after.

use core::array;
use core::f64::consts::PI;

use super::{MOST_SAMPLES, OVERLAP};
use crate::math::{cos, double, sin, single};

/// A complex number.
#[derive(Clone, Copy, Debug)]
struct Complex {
    real: f32,
    imaginary: f32,
}

/// The most numbers that are transformed.
const MOST: usize = MOST_SAMPLES / 2;

/// How a block fades in. It fades out by the same backwards.
pub(super) const WINDOW: [f32; OVERLAP] = {
    let mut window = [0.0; OVERLAP];
    let mut index = 0;
    while index < OVERLAP {
        let inner = sin(PI / 2.0 * (double(index) + 0.5) / double(OVERLAP));
        window[index] = single(sin(PI / 2.0 * inner * inner));
        index += 1;
    }
    window
};

/// The turns for blocks of 120, 240, 480 and 960 coefficients, each after those of all smaller ones.
static TURNS: [Complex; 900] = {
    let mut turns = [Complex::ZERO; 900];
    let mut start = 0;
    let mut count = 60;
    while count <= MOST {
        let mut index = 0;
        while index < count {
            let angle = PI * (double(index) + 0.125) / double(2 * count);
            turns[start + index] = Complex::unit(angle);
            index += 1;
        }
        start += count;
        count *= 2;
    }
    turns
};

/// The numbers with an absolute value of 1, a [`MOST`]th of a turn apart.
static ROOTS: [Complex; MOST] = {
    let mut roots = [Complex::ZERO; MOST];
    let mut index = 0;
    while index < MOST {
        roots[index] = Complex::unit(2.0 * PI * double(index) / double(MOST));
        index += 1;
    }
    roots
};

impl Complex {
    const ZERO: Self = Self::new(0.0, 0.0);

    const fn new(real: f32, imaginary: f32) -> Self {
        Self { real, imaginary }
    }

    /// The one with an absolute value of 1 at this angle.
    const fn unit(angle: f64) -> Self {
        Self::new(single(cos(angle)), single(sin(angle)))
    }

    fn plus(self, other: Self) -> Self {
        Self::new(self.real + other.real, self.imaginary + other.imaginary)
    }

    fn minus(self, other: Self) -> Self {
        Self::new(self.real - other.real, self.imaginary - other.imaginary)
    }

    fn times(self, other: Self) -> Self {
        Self::new(
            self.real * other.real - self.imaginary * other.imaginary,
            self.real * other.imaginary + self.imaginary * other.real,
        )
    }

    fn scaled(self, factor: f32) -> Self {
        Self::new(self.real * factor, self.imaginary * factor)
    }

    /// Turned by a right angle.
    fn turned(self) -> Self {
        Self::new(-self.imaginary, self.real)
    }
}

/// Analyze one block plus the overlap it shares with the next one.
/// The window and folding here are the transpose of [`invert`]. Conjugating
/// before and after the two turns lets both directions use the same FFT.
pub(super) fn forward(input: &[f32], coefficients: &mut [f32]) {
    let size = coefficients.len();
    let count = size / 2;
    let half = OVERLAP / 2;
    debug_assert_eq!(input.len(), size + OVERLAP);
    let folded = |index: usize| {
        if index < half {
            let near = half - 1 - index;
            let far = half + index;
            WINDOW[far] * input[far] - WINDOW[near] * input[near]
        } else if index < size - half {
            input[index + half]
        } else {
            let near = index + half - size;
            let far = OVERLAP - 1 - near;
            WINDOW[far] * input[size + near] + WINDOW[near] * input[size + far]
        }
    };

    let turns = &TURNS[count - 60..][..count];
    let mut values = [Complex::ZERO; MOST];
    let values = &mut values[..count];
    for (index, (value, &turn)) in values.iter_mut().zip(turns).enumerate() {
        let time = Complex::new(-folded(2 * index), -folded(size - 1 - 2 * index));
        *value = time.times(turn);
    }
    transform(values);
    let scale = 1.0 / single(double(count));
    for (index, (&value, &turn)) in values.iter().zip(turns).enumerate() {
        let pair = value.times(turn).scaled(scale);
        coefficients[2 * index] = pair.imaginary;
        coefficients[size - 1 - 2 * index] = -pair.real;
    }
}

/// Makes the next samples of a block of `out.len()` coefficients, which are every `step`th from `start` on. `tail` is
/// what the block before has for the first [`OVERLAP`] of them, and gets what this one has for those after it.
pub(super) fn invert(
    coefficients: &[f32],
    start: usize,
    step: usize,
    out: &mut [f32],
    tail: &mut [f32; OVERLAP],
) {
    let size = out.len();
    let count = size / 2;
    let turns = &TURNS[count - 60..][..count];
    let coefficient = |index: usize| coefficients[start + step * index];

    let mut values = [Complex::ZERO; MOST];
    let values = &mut values[..count];
    for (index, (value, &turn)) in values.iter_mut().zip(turns).enumerate() {
        let (high, low) = (coefficient(size - 1 - 2 * index), coefficient(2 * index));
        *value = Complex::new(-high, -low).times(turn);
    }
    transform(values);
    for (value, &turn) in values.iter_mut().zip(turns) {
        *value = value.times(turn);
    }
    // These are all that differ, from the middle of the first half to that of the second.
    let sample = |index: usize| {
        if index.is_multiple_of(2) {
            -values[index / 2].real
        } else {
            values[count - 1 - index / 2].imaginary
        }
    };

    let half = OVERLAP / 2;
    for near in 0..half {
        let far = OVERLAP - 1 - near;
        let value = sample(half - 1 - near);
        out[near] = tail[near] - WINDOW[near] * value;
        out[far] = tail[far] + WINDOW[far] * value;
    }
    for (index, out) in out.iter_mut().enumerate().skip(OVERLAP) {
        *out = sample(index - half);
    }
    for near in 0..half {
        let far = OVERLAP - 1 - near;
        let value = sample(size - half + near);
        tail[far] = WINDOW[near] * value;
        tail[near] = WINDOW[far] * value;
    }
}

/// The inverse Fourier transform of 60, 120, 240 or 480 numbers, which is not scaled.
///
/// Each pass splits what is left into fewer, larger groups (the method of Stockham), so that the results are in order
/// in the end.
fn transform(values: &mut [Complex]) {
    let mut other = [Complex::ZERO; MOST];
    let mut from = values;
    let mut to = &mut other[..from.len()];
    let mut is_swapped = false;
    let mut left = from.len();
    let mut stride = 1;
    while left > 1 {
        let radix = [4, 2, 3, 5]
            .into_iter()
            .find(|&radix| left.is_multiple_of(radix));
        let pass = Pass { left, stride };
        match radix {
            Some(4) => pass.run(from, to, four),
            Some(2) => pass.run(from, to, two),
            Some(3) => pass.run(from, to, three),
            _ => pass.run(from, to, five),
        }
        let radix = radix.unwrap_or(5);
        left /= radix;
        stride *= radix;
        (from, to) = (to, from);
        is_swapped = !is_swapped;
    }
    if is_swapped {
        to.copy_from_slice(from);
    }
}

/// One pass of [`transform`].
struct Pass {
    /// How many numbers belong together.
    left: usize,

    /// How far they are apart.
    stride: usize,
}

impl Pass {
    /// Transforms each N numbers that are as far apart as they can be.
    fn run<const N: usize>(
        &self,
        from: &[Complex],
        to: &mut [Complex],
        small: fn([Complex; N]) -> [Complex; N],
    ) {
        let Self { left, stride } = *self;
        let apart = left / N;
        for (place, to) in to.chunks_exact_mut(stride * N).enumerate() {
            let turns: [Complex; N] = array::from_fn(|index| ROOTS[place * index * (MOST / left)]);
            for offset in 0..stride {
                let input = array::from_fn(|index| from[offset + stride * (place + index * apart)]);
                let output = small(input);
                for (index, (value, turn)) in output.into_iter().zip(turns).enumerate() {
                    to[offset + stride * index] = value.times(turn);
                }
            }
        }
    }
}

fn two([a, b]: [Complex; 2]) -> [Complex; 2] {
    [a.plus(b), a.minus(b)]
}

fn four([a, b, c, d]: [Complex; 4]) -> [Complex; 4] {
    let (even, odd) = (two([a, c]), two([b, d]));
    let turned = odd[1].turned();
    [
        even[0].plus(odd[0]),
        even[1].plus(turned),
        even[0].minus(odd[0]),
        even[1].minus(turned),
    ]
}

fn three([a, b, c]: [Complex; 3]) -> [Complex; 3] {
    const SINE: f32 = single(sin(2.0 * PI / 3.0));

    let sum = b.plus(c);
    let middle = a.minus(sum.scaled(0.5));
    let side = b.minus(c).turned().scaled(SINE);
    [a.plus(sum), middle.plus(side), middle.minus(side)]
}

fn five([zero, one, two, three, four]: [Complex; 5]) -> [Complex; 5] {
    const COSINES: [f32; 2] = [single(cos(2.0 * PI / 5.0)), single(cos(4.0 * PI / 5.0))];
    const SINES: [f32; 2] = [single(sin(2.0 * PI / 5.0)), single(sin(4.0 * PI / 5.0))];

    // The first and the last are mirrored, and so are the second and the one before the last.
    let (outer, inner) = (one.plus(four), two.plus(three));
    let (outer_side, inner_side) = (one.minus(four).turned(), two.minus(three).turned());
    let first = zero
        .plus(outer.scaled(COSINES[0]))
        .plus(inner.scaled(COSINES[1]));
    let second = zero
        .plus(outer.scaled(COSINES[1]))
        .plus(inner.scaled(COSINES[0]));
    let first_side = outer_side
        .scaled(SINES[0])
        .plus(inner_side.scaled(SINES[1]));
    let second_side = outer_side
        .scaled(SINES[1])
        .minus(inner_side.scaled(SINES[0]));
    [
        zero.plus(outer).plus(inner),
        first.plus(first_side),
        second.plus(second_side),
        second.minus(second_side),
        first.minus(first_side),
    ]
}

#[cfg(test)]
mod tests {
    use super::{OVERLAP, forward, invert};
    use alloc::vec;

    #[test]
    fn all_block_sizes_cancel_the_overlap() {
        for size in [120, 240, 480, 960] {
            let mut input = vec![0.0; size * 4 + OVERLAP];
            let mut state = 1_u16;
            for sample in &mut input[OVERLAP..3 * size + OVERLAP] {
                state = state.wrapping_mul(25173).wrapping_add(13849);
                *sample = f32::from(state) / 32768.0 - 1.0;
            }
            let mut tail = [0.0; OVERLAP];
            let mut spectrum = vec![0.0; size];
            let mut out = vec![0.0; size];
            for block in input.windows(size + OVERLAP).step_by(size) {
                forward(block, &mut spectrum);
                invert(&spectrum, 0, 1, &mut out, &mut tail);
                for (&have, &want) in out.iter().zip(block) {
                    assert!((have - want).abs() < 2e-6, "{size}: {have} vs {want}");
                }
            }
        }
    }
}
