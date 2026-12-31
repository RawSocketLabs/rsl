//! Centered low-pass interpolation on the 48 kHz output clock.

use std::f64::consts::PI;

use media_opus::RATE;

use crate::exact::Exact;

/// Both channels use the same phase. For mono the second entry stays zero.
pub(super) type Frame = [f32; 2];

/// Enough samples on both sides for a narrow transition below the lower Nyquist frequency.
const WING: u32 = 48;

/// Limit the coefficient table even for rates that are coprime with 48,000.
const GRID: u32 = 256;

/// A rational clock and a sliding window of input at the original sample rate.
/// Only the convolution weights are approximate. The clock never accumulates rounding error.
pub(super) struct Filter {
    /// Input ticks advanced per output sample in units of 1 / period.
    step: u32,

    /// Distinct fractional positions on the input clock.
    period: u32,

    /// Fractional part of the next position, below period.
    phase: u32,

    /// Samples still needed on the right of the next position.
    need: u32,

    /// Output samples still due, including those emitted at the end.
    remaining: u64,

    /// Number of input samples per interpolation.
    width: usize,

    /// One row per phase, or a uniform grid including the right endpoint.
    weights: Vec<f64>,

    /// History stored twice so the next window is always contiguous.
    history: Vec<Frame>,

    /// Index of the oldest frame in the first copy.
    first: usize,
}

impl Filter {
    /// `output` was rounded once for the entire selection, including any gaps.
    pub(super) fn new(rate: u32, output: u64) -> Self {
        let divisor = Exact::common_divisor(u128::from(rate), u128::from(RATE));
        let divisor = u32::try_from(divisor).expect("divides 48,000");
        let period = RATE / divisor;

        // Widen the window when decimating to keep the same transition band
        // in output Hz. At 384 kHz there are at most 257 rows of 768 taps.
        let wing = (WING * rate.max(RATE)).div_ceil(RATE);
        let width = 2 * wing;
        let cutoff = 0.94 * f64::from(RATE) / f64::from(rate.max(RATE));
        let grid = period.min(GRID);
        let rows = grid + u32::from(period > GRID);
        let mut weights = Vec::with_capacity((width * rows) as usize);
        for row in 0..rows {
            let phase = f64::from(row) / f64::from(grid);
            let at = weights.len();
            for tap in 0..width {
                let distance = f64::from(tap + 1) - f64::from(wing) - phase;
                let x = PI * distance;
                let sinc = if x == 0.0 {
                    cutoff
                } else {
                    (cutoff * x).sin() / x
                };

                // Blackman window, centered at the exact fractional position.
                let angle = x / f64::from(wing);
                let window = 0.42 + 0.50 * angle.cos() + 0.08 * (2.0 * angle).cos();
                weights.push(sinc * window);
            }

            // Preserve a constant signal at every phase, including the endpoints.
            let taps = &mut weights[at..];
            let gain = taps.iter().sum::<f64>();
            for tap in taps {
                *tap /= gain;
            }
        }
        Self {
            step: rate / divisor,
            period,
            phase: 0,
            need: wing + 1,
            remaining: output,
            width: width as usize,
            weights,
            history: Vec::new(),
            first: 0,
        }
    }

    /// Consume one frame and take every output frame it makes available.
    pub(super) fn push(&mut self, frame: Frame) -> impl Iterator<Item = Frame> + '_ {
        if self.history.is_empty() {
            // Extend the first sample into the missing left half of the window.
            self.history.resize(2 * self.width, frame);
        }
        self.add(frame);
        std::iter::from_fn(|| self.next())
    }

    /// Extend the last frame only as far as the planned output requires.
    pub(super) fn finish(mut self) -> impl Iterator<Item = Frame> {
        std::iter::from_fn(move || {
            if self.remaining == 0 || self.history.is_empty() {
                return None;
            }
            let last = self.history[self.first + self.width - 1];
            while self.need > 0 {
                self.add(last);
            }
            self.next()
        })
    }

    fn add(&mut self, frame: Frame) {
        self.history[self.first] = frame;
        self.history[self.first + self.width] = frame;
        self.first += 1;
        if self.first == self.width {
            self.first = 0;
        }
        self.need -= 1;
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped to the encoder's f32 input range"
    )]
    fn next(&mut self) -> Option<Frame> {
        if self.need > 0 || self.remaining == 0 {
            return None;
        }
        let point = self.phase * self.period.min(GRID);
        let row = point / self.period;
        let fraction = point % self.period;
        let mut value = self.at(row);
        if fraction != 0 {
            // The final row is phase one on this window. Phase zero on
            // the same window would be one sample too early.
            let other = self.at(row + 1);
            let part = f64::from(fraction) / f64::from(self.period);
            for (sample, right) in value.iter_mut().zip(other) {
                *sample += part * (right - *sample);
            }
        }

        self.remaining -= 1;
        self.phase += self.step;
        self.need = self.phase / self.period;
        self.phase %= self.period;
        Some(value.map(|sample| sample.clamp(-1.0, 1.0) as f32))
    }

    fn at(&self, row: u32) -> [f64; 2] {
        let weights = &self.weights[row as usize * self.width..][..self.width];
        let mut left = 0.0;
        let mut right = 0.0;
        for (&[l, r], weight) in self.history[self.first..].iter().zip(weights) {
            left += f64::from(l) * weight;
            right += f64::from(r) * weight;
        }
        [left, right]
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::{Filter, Frame};

    fn converted(rate: u32, samples: impl IntoIterator<Item = Frame>, count: u64) -> Vec<Frame> {
        let mut filter = Filter::new(rate, count);
        let mut result = Vec::new();
        for sample in samples {
            result.extend(filter.push(sample));
        }
        result.extend(filter.finish());
        assert_eq!(result.len() as u64, count);
        result
    }

    #[test]
    fn endpoints_keep_constant_signals_and_bound_the_table() {
        let frame = [0.375, -0.25];
        for rate in [8_000, 11_025, 44_100, 47_999, 96_000, 383_999, 384_000] {
            let count = (1_000 * 48_000 + rate / 2) / rate;
            let output = converted(rate, [frame; 1_000], count.into());
            for value in output {
                assert_eq!(value.map(f32::to_bits), frame.map(f32::to_bits), "{rate}");
            }
        }
        let filter = Filter::new(383_999, 10);
        assert!(filter.weights.len() <= 257 * 768);
        assert_eq!(converted(384_000, [frame], 1), [frame]);
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "the test signal has amplitude 0.75"
    )]
    fn tone(rate: u32, hz: u32, i: u32) -> f32 {
        (0.75 * (TAU * f64::from(hz) * f64::from(i) / f64::from(rate)).sin()) as f32
    }

    #[test]
    fn tones_follow_the_output_clock_even_across_the_last_fractional_phase() {
        for (rate, hz, tolerance) in [
            (8_000, 3_000, 0.0001),
            (44_100, 20_000, 0.04),
            (47_999, 7_000, 0.0001),
            (47_971, 7_000, 0.0001),
            (48_001, 7_000, 0.0001),
            (96_000, 20_000, 0.0001),
            (384_000, 20_000, 0.0001),
        ] {
            let frames = (0..(rate + 5) / 10).map(|i| [tone(rate, hz, i), tone(rate, 1_000, i)]);
            let output = converted(rate, frames, 4_800);

            // Exclude the region that depends on the chosen endpoint extension.
            for i in 320..4_480_u32 {
                let [left, right] = output[i as usize];
                let error = (left - tone(48_000, hz, i)).abs();
                assert!(error < tolerance, "{rate} Hz, sample {i}, error {error}");
                assert!(
                    (right - tone(48_000, 1_000, i)).abs() < 0.0001,
                    "{rate} Hz, sample {i}"
                );
            }
        }
    }

    #[test]
    fn frequencies_above_output_nyquist_do_not_fold_back() {
        for (rate, hz) in [(96_000, 24_100), (96_000, 35_000), (192_000, 70_000)] {
            let input = (0..rate / 10).map(|i| [tone(rate, hz, i), 0.0]);
            let output = converted(rate, input, 4_800);
            let peak = output[96..4_704]
                .iter()
                .map(|pair| pair[0].abs())
                .fold(0.0_f32, f32::max);
            assert!(peak < 0.0003, "{rate} Hz, {hz} Hz, peak {peak}");
        }
    }

    #[test]
    fn overshoot_is_limited_after_filtering() {
        let step = (0..200).map(|i| if i < 100 { [-1.0, 1.0] } else { [1.0, -1.0] });
        let frames = converted(24_000, step, 400);
        assert!(frames.iter().flatten().all(|x| x.abs() <= 1.0));
        assert_eq!(frames[201], [1.0, -1.0]);
        assert_eq!(frames[197], [-1.0, 1.0]);
    }
}
