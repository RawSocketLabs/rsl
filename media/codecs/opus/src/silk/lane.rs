//! Makes the sound of one channel from its frames (RFC 6716 section 4.2.7.9).

use core::ops::{Shl, Shr};

use super::MOST_SAMPLES;
use super::fixed::{inverse, limit, quotient, round, scale};
use super::frame::Frame;
use super::lsf::{Filter, Lsf, MOST_ORDER};
use super::pulses::Pulses;

/// The most samples in 5 ms.
const MOST_PART: usize = MOST_SAMPLES / 4;

/// What a channel keeps from one frame for the next.
#[derive(Clone, Debug)]
pub(super) struct Lane {
    /// The sound of the last 20 ms, at its rate.
    history: [i16; MOST_SAMPLES],

    /// The last samples before the gain, Q14.
    last: [i32; MOST_ORDER],

    /// The last gain, Q16.
    gain: i32,

    /// The same as it is stored.
    gain_step: i32,

    /// The filter of the last frame, if there was one.
    lsf: Option<Lsf>,
}

impl Lane {
    pub(super) const fn new() -> Self {
        Self {
            history: [0; MOST_SAMPLES],
            last: [0; MOST_ORDER],
            gain: 1 << 16,
            gain_step: 10,
            lsf: None,
        }
    }

    /// Forgets the sound, for a frame that does not go on from the last one.
    pub(super) fn restart(&mut self) {
        *self = Self::new();
    }

    /// Makes the sound of a frame, which has 10 or 20 ms.
    pub(super) fn decode(&mut self, frame: &Frame, pulses: &Pulses, out: &mut [i16]) {
        let size = out.len() / frame.parts;
        // 20 ms, as with a frame that has all four parts.
        let start = 4 * size;
        let gains = frame.gains.values(frame.parts, &mut self.gain_step);

        let late = frame.lsf.filter();
        let before = self.lsf.replace(frame.lsf).filter(|_| frame.blend < 4);
        let early = before.map(|before| frame.lsf.blend(&before, frame.blend).filter());
        let filters = [early.unwrap_or(late), late];

        // Both have what was before the frame, and then the frame.
        let mut sound = [0; 2 * MOST_SAMPLES];
        sound[..start].copy_from_slice(&self.history[..start]);
        // What the filter did not expect, Q15 relative to the gain.
        let mut residual = [0; 2 * MOST_SAMPLES];

        let mut excitation = frame.excitation(pulses);
        for (part, values) in excitation
            .chunks_exact_mut(size)
            .take(frame.parts)
            .enumerate()
        {
            let filter = &filters[part / 2];
            let gain = gains[part];
            let now = start + part * size;
            // What is kept is relative to the gain, too.
            let change = (gain != self.gain).then(|| quotient(self.gain, gain, 16));
            self.gain = gain;
            if let Some(change) = change {
                rescale(&mut self.last, change);
            }

            if let Some(pitch) = &frame.pitch {
                let lag = pitch.lags[part];
                let from = now - lag - 2;
                if part == 0 || (part == 2 && early.is_some()) {
                    // The filter is a new one.
                    let mut factor = inverse(gain, 47);
                    if part == 0 {
                        factor = scale(factor, pitch.scale.into()).shl(2_u32);
                    }
                    let rest = filter.residual(&sound[from - filter.order()..now]);
                    for (value, rest) in residual[from..now].iter_mut().zip(rest) {
                        *value = scale(factor, rest.into());
                    }
                } else if let Some(change) = change {
                    rescale(&mut residual[from..now], change);
                }
                for (index, value) in (now..).zip(&mut *values) {
                    let before = residual[index - lag - 2..=index - lag + 2].iter().rev();
                    let repeated =
                        before
                            .zip(pitch.filters[part])
                            .fold(2_i32, |sum, (value, factor)| {
                                sum.wrapping_add(scale(*value, i32::from(factor) * 128))
                            });
                    *value = value.wrapping_add(repeated.shl(1_u32));
                    residual[index] = value.shl(1_u32);
                }
            }
            self.filter(filter, values, &mut sound[now..][..size]);
        }

        let end = start + out.len();
        out.copy_from_slice(&sound[start..end]);
        self.history[..start].copy_from_slice(&sound[end - start..end]);
    }

    /// Adds what the filter expects, and applies the gain.
    fn filter(&mut self, filter: &Filter, values: &[i32], out: &mut [i16]) {
        const MIN: i32 = i32::MIN / 16;
        const MAX: i32 = i32::MAX / 16;

        let mut all = [0; MOST_ORDER + MOST_PART];
        all[..MOST_ORDER].copy_from_slice(&self.last);
        for (index, (value, out)) in (MOST_ORDER..).zip(values.iter().zip(&mut *out)) {
            let expected = filter.expect(&all[..index]);
            // Only damaged frames get that far. The code in RFC 6716 has an overflow there, so this is as in libopus.
            all[index] = value.saturating_add(expected.clamp(MIN, MAX) * 16);
            *out = limit(round(scale(all[index], self.gain.shr(6_u32)), 8));
        }
        self.last
            .copy_from_slice(&all[values.len()..][..MOST_ORDER]);
    }
}

/// Multiplies all values with a Q16 number.
fn rescale(values: &mut [i32], factor: i32) {
    for value in values {
        *value = scale(*value, factor);
    }
}
