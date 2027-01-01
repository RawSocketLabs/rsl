//! How loud each band is (RFC 6716 section 4.3.2).

use core::array;
use core::ops::Range;

use super::tables::{BANDS, LEVEL_ODDS, MEANS};
use super::{Coefficients, MOST_CHANNELS, Shape};
use crate::math::{float, scale};
use crate::range::{RangeDecoder, RangeEncoder};

/// The level of each band of each channel: the base-2 logarithm of its amplitude, less the usual one.
#[derive(Clone, Copy, Debug)]
pub(super) struct Levels(pub(super) [[f32; BANDS]; MOST_CHANNELS]);

/// How bits beyond the first ones are spent on the level of a band.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Precision {
    /// How many each channel gets for sure.
    pub(super) bits: i32,

    /// Whether it is among the last to get one that is left over.
    pub(super) is_last: bool,
}

impl Precision {
    /// The most bits.
    pub(super) const MOST: i32 = 8;
}

impl Levels {
    /// For nothing to hear.
    pub(super) const SILENCE: Self = Self([[-28.0; BANDS]; MOST_CHANNELS]);

    /// For the usual loudness.
    pub(super) const USUAL: Self = Self([[0.0; BANDS]; MOST_CHANNELS]);

    /// Log amplitudes of the unquantized bands (section 5.3.2). Scale
    /// each nonempty band independently before the pulse search.
    pub(super) fn measure(shape: &Shape, coefficients: &mut Coefficients) -> Self {
        let mut target = Self::SILENCE;
        for (levels, values) in target
            .0
            .iter_mut()
            .zip(coefficients)
            .take(shape.channels.into())
        {
            for band in shape.bands.clone() {
                let part = &mut values[shape.place(band)];
                let energy = part.iter().map(|v| v * v).sum();
                let amplitude = libm::sqrtf(energy);
                levels[band] = (libm::log2f(amplitude) - MEANS[band]).max(-28.0);
                if amplitude > 0.0 {
                    scale(part, 1.0 / amplitude);
                }
            }
        }
        target
    }

    /// Quantize the prediction error, remembering the level that a decoder
    /// actually reconstructs when a large step has to be clipped.
    pub(super) fn write(
        &mut self,
        range: &mut RangeEncoder,
        shape: &Shape,
        target: &Self,
        alone: bool,
    ) {
        self.coarse(shape, alone, |ch, band, predicted, odds| {
            let error = target.0[ch][band] - predicted;
            write_step(range, odds, rounded(error))
        });
    }

    /// Reads by how many whole steps of 6 dB the levels differ from what those of the last frame, in `self`, and of
    /// the bands below make likely.
    pub(super) fn read(&mut self, range: &mut RangeDecoder, shape: &Shape, is_alone: bool) {
        self.coarse(shape, is_alone, |_, _, _, odds| read_step(range, odds));
    }

    /// Both encoder and decoder predict each coarse level from reconstructed values.
    fn coarse(
        &mut self,
        shape: &Shape,
        is_alone: bool,
        mut code: impl FnMut(usize, usize, f32, [u8; 2]) -> i32,
    ) {
        let odds = &LEVEL_ODDS[usize::from(shape.size)][usize::from(is_alone)];
        let (from_last, from_below) = if is_alone {
            (0.0, 1.0 - 4915.0 / 32768.0)
        } else {
            (
                FROM_LAST[usize::from(shape.size)],
                FROM_BELOW[usize::from(shape.size)],
            )
        };
        let mut below = [0.0; MOST_CHANNELS];
        for band in shape.bands.clone() {
            for (ch, (levels, below)) in self
                .0
                .iter_mut()
                .zip(&mut below)
                .take(shape.channels.into())
                .enumerate()
            {
                let level = &mut levels[band];
                let predicted = from_last * level.max(-9.0) + *below;
                let step = float(code(ch, band, predicted, odds[band]));
                *level = predicted + step;
                *below += from_below * step;
            }
        }
    }

    /// The nearest of the equally spaced subdivisions of the coarse level.
    pub(super) fn write_fine(
        &mut self,
        range: &mut RangeEncoder,
        shape: &Shape,
        precision: &[Precision; BANDS],
        target: &Self,
    ) {
        self.fine(shape, precision, |ch, band, level, bits| {
            let count = 1 << bits;
            let error = target.0[ch][band] - level;
            let step = rounded((error + 0.5) * float(count) - 0.5).clamp(0, count - 1);
            range.raw(step.cast_unsigned(), bits);
            step
        });
    }

    /// Fill the last bits in the same priority and channel order as the decoder.
    pub(super) fn write_last(
        &mut self,
        range: &mut RangeEncoder,
        shape: &Shape,
        precision: &[Precision; BANDS],
        target: &Self,
    ) {
        self.last(
            shape,
            precision,
            range.len() - range.used(),
            |ch, band, level| {
                let high = target.0[ch][band] >= level;
                range.raw(u32::from(high), 1);
                high
            },
        );
    }

    /// Makes them more precise by the bits that each band has for that.
    pub(super) fn refine(
        &mut self,
        range: &mut RangeDecoder,
        shape: &Shape,
        precision: &[Precision; BANDS],
    ) {
        self.fine(shape, precision, |_, _, _, bits| {
            range.raw(bits).cast_signed()
        });
    }

    fn fine(
        &mut self,
        shape: &Shape,
        precision: &[Precision; BANDS],
        mut code: impl FnMut(usize, usize, f32, u32) -> i32,
    ) {
        for band in shape.bands.clone() {
            let bits = precision[band].bits.cast_unsigned();
            if bits == 0 {
                continue;
            }
            for (ch, levels) in self.0[..shape.channels.into()].iter_mut().enumerate() {
                let steps = code(ch, band, levels[band], bits);
                levels[band] += (float(steps) + 0.5) / float(1 << bits) - 0.5;
            }
        }
    }

    /// Spends bits that nothing else has used, one for each channel of a band.
    pub(super) fn finish(
        &mut self,
        range: &mut RangeDecoder,
        shape: &Shape,
        precision: &[Precision; BANDS],
    ) {
        self.last(shape, precision, range.len() - range.used(), |_, _, _| {
            range.raw(1) == 1
        });
    }

    fn last(
        &mut self,
        shape: &Shape,
        precision: &[Precision; BANDS],
        mut left: i32,
        mut high: impl FnMut(usize, usize, f32) -> bool,
    ) {
        let needed = i32::from(shape.channels);
        for is_last in [false, true] {
            for band in shape.bands.clone() {
                let Precision { bits, .. } = precision[band];
                if left < needed {
                    return;
                }
                if bits >= Precision::MOST || precision[band].is_last != is_last {
                    continue;
                }
                for (ch, levels) in self.0[..shape.channels.into()].iter_mut().enumerate() {
                    let step = if high(ch, band, levels[band]) {
                        0.5
                    } else {
                        -0.5
                    };
                    levels[band] += step / float(2 << bits);
                }
                left -= needed;
            }
        }
    }

    /// Makes these bands of the first channels quieter by `step`, but not more than `lowest`.
    pub(super) fn lower(
        &mut self,
        channels: usize,
        bands: &Range<usize>,
        step: f32,
        lowest: &Self,
    ) {
        for (levels, lowest) in self.0.iter_mut().zip(&lowest.0).take(channels) {
            for band in bands.clone() {
                levels[band] = lowest[band].max(levels[band] - step);
            }
        }
    }

    /// Makes them safe to read those of a frame from after as many others as `missing` were, as they are not what the
    /// encoder had. `last` has those of the last two frames that were there.
    pub(super) fn recover(&mut self, last: &[Self; 2], shape: &Shape, missing: i32) {
        // Short frames are more different from each other.
        let margin = match shape.size {
            0 => 1.5,
            1 => 0.5,
            _ => 0.0,
        };
        for (channel, levels) in self.0.iter_mut().enumerate() {
            for band in shape.bands.clone() {
                let level = levels[band];
                let [one, two] = [0, 1].map(|index: usize| last[index].0[channel][band]);
                let safe = if level < one.max(two) {
                    // It gets quieter, so go on with that.
                    let step = (one - level).max(0.5 * (two - level)).min(2.0);
                    let step = float(1 + missing) * step;
                    (level - step.max(0.0)).max(-20.0)
                } else {
                    level.min(one).min(two)
                };
                levels[band] = safe - margin;
            }
        }
    }

    /// How much to multiply the coefficients of each band with. Those outside `bands` get nothing.
    pub(super) fn amplitudes(&self, channel: usize, bands: &Range<usize>) -> [f32; BANDS] {
        array::from_fn(|band| {
            if !bands.contains(&band) {
                return 0.0;
            }
            // The reference decoder has the same limit since RFC 8251.
            let level = self.0[channel][band] + MEANS[band];
            libm::exp2f(level.min(32.0))
        })
    }

    /// Sets all bands outside of `bands`.
    pub(super) fn set_others(&mut self, bands: &Range<usize>, level: f32) {
        for levels in &mut self.0 {
            levels[..bands.start].fill(level);
            levels[bands.end..].fill(level);
        }
    }

    /// Combines each level with another.
    pub(super) fn with(&self, other: &Self, combine: impl Fn(f32, f32) -> f32) -> Self {
        Self(array::from_fn(|channel| {
            let (levels, others) = (&self.0[channel], &other.0[channel]);
            array::from_fn(|band| combine(levels[band], others[band]))
        }))
    }

    /// Both channels at once: the higher level of each band.
    pub(super) fn highest(&self) -> [f32; BANDS] {
        array::from_fn(|band| self.0[0][band].max(self.0[1][band]))
    }
}

/// How much of the last level is left, by frame length.
const FROM_LAST: [f32; 4] = [
    29440.0 / 32768.0,
    26112.0 / 32768.0,
    21248.0 / 32768.0,
    16384.0 / 32768.0,
];

/// How much of a step in one band also holds for the next, by frame length.
const FROM_BELOW: [f32; 4] = [
    1.0 - 30147.0 / 32768.0,
    1.0 - 22282.0 / 32768.0,
    1.0 - 12124.0 / 32768.0,
    1.0 - 6554.0 / 32768.0,
];

/// Quantization steps are bounded by the measured levels and the eight
/// refinement bits, well within the signed range.
#[expect(clippy::cast_possible_truncation, reason = "rounded and bounded")]
fn rounded(value: f32) -> i32 {
    libm::floorf(value + 0.5) as i32
}

/// Write a signed Laplace variate using the decoder's intervals. The short
/// fallbacks matter near the end of a very small packet.
fn write_step(range: &mut RangeEncoder, [zero, decay]: [u8; 2], step: i32) -> i32 {
    const ALL: u32 = 32768;

    if !range.has(15) {
        if range.has(2) {
            let sent = step.clamp(-1, 1);
            range.symbol(
                match sent {
                    -1 => 1,
                    1 => 2,
                    _ => 0,
                },
                &[2, 1, 0],
                2,
            );
            return sent;
        }
        if range.has(1) {
            range.bit(step < 0, 1);
            return -i32::from(step < 0);
        }
        return -1;
    }
    let zero = u32::from(zero) * 128;
    if step == 0 {
        range.put(0, zero, ALL);
        return 0;
    }
    let decay = u32::from(decay) * 64;
    let mut start = zero;
    let mut size = (ALL - 32 - zero) * (16384 - decay) / ALL + 1;
    let mut number = 1;
    while number < step.unsigned_abs() && start + 2 * size < ALL {
        start += 2 * size;
        size = 2 * (size - 1) * decay / ALL + 1;
        number += 1;
    }
    if step > 0 {
        start += size;
    }
    range.put(start, (start + size).min(ALL), ALL);
    number.cast_signed() * step.signum()
}

/// A step, in whichever way there are bits left for.
fn read_step(range: &mut RangeDecoder, [zero, decay]: [u8; 2]) -> i32 {
    if range.has(15) {
        read_laplace(range, u32::from(zero) * 128, u32::from(decay) * 64)
    } else if range.has(2) {
        [0, -1, 1][usize::from(range.symbol(&[2, 1, 0], 2))]
    } else if range.has(1) {
        -i32::from(range.bit(1))
    } else {
        -1
    }
}

/// A number that is the less likely the further it is from 0. `zero` is how likely that is, and `decay` how likely each
/// other one is compared to that before it, both in parts of 32,768.
fn read_laplace(range: &mut RangeDecoder, zero: u32, decay: u32) -> i32 {
    /// Every number has at least this many.
    const LEAST: u32 = 1;
    const ALL: u32 = 32768;

    let at = range.position(ALL);
    if at < zero {
        range.take(0, zero, ALL);
        return 0;
    }
    let mut number = 1;
    let mut start = zero;
    let mut size = (ALL - 32 * LEAST - zero) * (16384 - decay) / ALL + LEAST;
    // Each has two parts of this size, of which the first is for the negative one.
    while size > LEAST && at >= start + 2 * size {
        start += 2 * size;
        size = 2 * (size - LEAST) * decay / ALL + LEAST;
        number += 1;
    }
    if size == LEAST {
        let more = (at - start) / (2 * LEAST);
        start += 2 * more * LEAST;
        number += more.cast_signed();
    }
    let is_negative = at < start + size;
    if !is_negative {
        start += size;
    }
    range.take(start, (start + size).min(ALL), ALL);
    if is_negative { -number } else { number }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_prediction_errors_saturate_at_the_last_interval() {
        for odds in LEVEL_ODDS.iter().flatten().flatten() {
            for step in -64..=64 {
                let mut bytes = [0; 2];
                let mut enc = RangeEncoder::new(&mut bytes);
                let chosen = write_step(&mut enc, *odds, step);
                let state = enc.finish().unwrap();
                let mut dec = RangeDecoder::new(&bytes);
                assert_eq!(read_step(&mut dec, *odds), chosen);
                assert_eq!(dec.state(), state);
                assert_eq!(chosen.signum(), step.signum());
                assert!(chosen.abs() <= step.abs());
                if step.abs() <= 8 {
                    assert_eq!(chosen, step);
                }
            }
        }
    }
}
