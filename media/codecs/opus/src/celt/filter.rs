//! What is done to the sound of a channel after the inverse MDCT (RFC 6716 sections 4.3.7.1 and 4.3.7.2).

use super::mdct::WINDOW;
use super::{MOST_SAMPLES, OVERLAP};

/// The sound of one channel.
#[derive(Clone, Debug)]
pub(super) struct Lane {
    /// What came before, and then the samples of the frame.
    sound: [f32; HISTORY + MOST_SAMPLES],

    /// The last sample, after [`Lane::finish`].
    last: f32,
}

/// Adds what was heard one period before, for sounds with a pitch.
#[derive(Clone, Copy, Debug)]
pub(super) struct Comb {
    /// How many samples a period has.
    period: usize,

    /// How much of the sample one period before is added, of those next to it, and of those two away.
    gains: [f32; 3],
}

/// The longest period, and two samples more.
const HISTORY: usize = 1024;

impl Comb {
    /// Adds nothing.
    pub(super) const OFF: Self = Self {
        period: 0,
        gains: [0.0; 3],
    };

    /// Of three forms, 0 lets the least of the high sounds through, and 2 the most.
    pub(super) fn new(period: usize, gain: f32, form: u8) -> Self {
        const FORMS: [[f32; 3]; 3] = [
            [0.306_640_63, 0.217_041_02, 0.129_638_67],
            [0.463_867_2, 0.268_066_4, 0.0],
            [0.799_804_7, 0.100_097_656, 0.0],
        ];
        Self {
            period,
            gains: FORMS[usize::from(form)].map(|part| gain * part),
        }
    }

    fn is_off(&self) -> bool {
        self.gains[0] <= 0.0
    }

    /// What to add to the sample at `index`.
    fn echo(&self, sound: &[f32], index: usize) -> f32 {
        // Only [`Comb::OFF`] has a shorter one. It adds nothing, but must not look past the end.
        let middle = index - self.period.max(15);
        let [center, near, far] = self.gains;
        center * sound[middle]
            + near * (sound[middle - 1] + sound[middle + 1])
            + far * (sound[middle - 2] + sound[middle + 2])
    }
}

impl Lane {
    pub(super) const fn new() -> Self {
        Self {
            sound: [0.0; HISTORY + MOST_SAMPLES],
            last: 0.0,
        }
    }

    /// The samples of the frame, which are this many.
    pub(super) fn frame(&mut self, samples: usize) -> &mut [f32] {
        &mut self.sound[HISTORY..][..samples]
    }

    /// Filters the samples from `start` to `end`, of which the first [`OVERLAP`] fade from one filter to the other.
    pub(super) fn filter(&mut self, start: usize, end: usize, from: &Comb, to: &Comb) {
        let (start, end) = (HISTORY + start, HISTORY + end);
        if !(from.is_off() && to.is_off()) {
            for (index, part) in (start..end).zip(WINDOW) {
                let part = part * part;
                let echo = (1.0 - part) * from.echo(&self.sound, index)
                    + part * to.echo(&self.sound, index);
                self.sound[index] += echo;
            }
        }
        if !to.is_off() {
            for index in start + OVERLAP..end {
                self.sound[index] += to.echo(&self.sound, index);
            }
        }
    }

    /// Makes high sounds quieter again, which the encoder made louder, and writes the frame to `out`, scaled by `gain`.
    /// Then there is room for the next.
    pub(super) fn finish(&mut self, out: &mut [f32], gain: f32) {
        const KEPT: f32 = 0.850_006_1;

        /// Far below anything to hear. Less than this is made 0, as numbers that are much closer to it can take far
        /// longer to compute with.
        const LEAST: f32 = 1e-20;

        for (out, sample) in out.iter_mut().zip(&self.sound[HISTORY..]) {
            let value = sample + KEPT * self.last;
            self.last = if value.abs() < LEAST { 0.0 } else { value };
            *out = self.last * gain;
        }
        let samples = out.len();
        self.sound.copy_within(samples..samples + HISTORY, 0);
    }
}
