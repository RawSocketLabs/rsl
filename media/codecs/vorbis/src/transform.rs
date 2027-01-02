//! Inverse MDCT and Vorbis window (§4.3.1 and §4.3.7).

use alloc::{vec, vec::Vec};
use core::f64::consts::PI;

/// Complex pair for the inverse Fourier transform.
type Complex = (f64, f64);

fn phase(angle: f64) -> Complex {
    let (sin, cos) = libm::sincos(angle);
    (cos, sin)
}

fn multiply((a, b): Complex, (c, d): Complex) -> Complex {
    (a * c - b * d, a * d + b * c)
}

/// Unnormalized inverse MDCT via a zero-padded, phase-shifted inverse FFT.
#[expect(
    clippy::cast_precision_loss,
    reason = "block sizes and indices are at most 8192"
)]
pub(crate) fn imdct(spectrum: &[f64]) -> Vec<f64> {
    let size = spectrum.len() * 2;
    let step = 2.0 * PI / size as f64;
    let shift = 0.5 + size as f64 / 4.0;
    let mut fft = vec![(0.0, 0.0); size];
    let reverse_shift = usize::BITS - size.trailing_zeros();
    for (bin, &value) in spectrum.iter().enumerate() {
        let (re, im) = phase(step * shift * bin as f64);
        fft[bin.reverse_bits() >> reverse_shift] = (re * value, im * value);
    }
    for order in 1..=size.trailing_zeros() {
        let width = 1 << order;
        let half = width / 2;
        for index in 0..half {
            let rotation = phase(2.0 * PI * index as f64 / width as f64);
            for group in fft.chunks_exact_mut(width) {
                let (a, b) = group[index];
                let (c, d) = multiply(group[index + half], rotation);
                group[index] = (a + c, b + d);
                group[index + half] = (a - c, b - d);
            }
        }
    }
    fft.into_iter()
        .enumerate()
        .map(|(sample, value)| multiply(value, phase(step * (sample as f64 + shift) / 2.0)).0)
        .collect()
}

/// Window with independently sized leading and trailing ramps.
#[expect(
    clippy::cast_precision_loss,
    reason = "block sizes and indices are at most 8192"
)]
pub(crate) fn window(size: usize, left: usize, right: usize) -> Vec<f64> {
    let left_start = (size - left) / 4;
    let right_start = (3 * size - right) / 4;
    let right_end = right_start + right / 2;
    let mut window = vec![0.0; size];
    let ramp = |i: usize, width: usize| {
        let inner = libm::sin(PI * (i as f64 + 0.5) / width as f64);
        libm::sin(PI / 2.0 * inner * inner)
    };
    for (i, value) in window[left_start..left_start + left / 2]
        .iter_mut()
        .enumerate()
    {
        *value = ramp(i, left);
    }
    window[left_start + left / 2..right_start].fill(1.0);
    for (i, value) in window[right_start..right_end].iter_mut().rev().enumerate() {
        *value = ramp(i, right);
    }
    window
}

#[cfg(test)]
mod tests {
    use super::{PI, imdct, window};

    #[test]
    fn impulse_has_the_direct_imdct_phase_and_scale() {
        let mut spectrum = [0.0; 32];
        spectrum[7] = 1.0;
        for (sample, actual) in (0_u32..).zip(imdct(&spectrum)) {
            let expected = libm::cos(PI / 32.0 * (f64::from(sample) + 16.5) * 7.5);
            assert!((actual - expected).abs() < 1e-12);
        }
    }

    #[test]
    fn unequal_blocks_have_complementary_squared_windows() {
        for (previous, next) in [(64, 256), (256, 64)] {
            let first = window(previous, previous, next.min(previous));
            let second = window(next, previous.min(next), next);
            let distance = (previous + next) / 4;
            for i in 0..distance {
                let old = first.get(previous / 2 + i).copied().unwrap_or(0.0);
                let new = (i + next / 2)
                    .checked_sub(distance)
                    .map_or(0.0, |j| second[j]);
                assert!((old * old + new * new - 1.0).abs() < 1e-12);
            }
        }
    }
}
