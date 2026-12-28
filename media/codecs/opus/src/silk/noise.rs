//! The noise that is heard behind a voice. It goes on where a frame is missing, so that it does not get silent there.

use core::ops::{BitAnd, Shl, Shr};

use super::fixed::{random, root, scale};
use super::frame::Frame;
use super::lsf::{Lsf, MOST_ORDER};
use super::{MOST_PART, MOST_SAMPLES};

/// What the frames without a voice sound like.
#[derive(Clone, Debug)]
pub(super) struct Background {
    /// How many samples 5 ms have. With another rate it starts anew.
    size: usize,

    /// About the filter of the last ones.
    lsf: Lsf,

    /// About their gain, Q16.
    gain: i32,

    /// What went into their filters, Q14, of which the latest comes first.
    source: [i32; MOST_SAMPLES],

    /// The last samples before the gain, Q14.
    last: [i32; MOST_ORDER],

    /// For the next random place.
    seed: i32,
}

impl Background {
    pub(super) const fn new() -> Self {
        Self {
            size: 0,
            lsf: Lsf::even(MOST_ORDER),
            gain: 0,
            source: [0; MOST_SAMPLES],
            last: [0; MOST_ORDER],
            seed: 0,
        }
    }

    /// Learns from a frame, if it has no voice. `source` is what goes into its filters, and `gains` are those of its parts.
    pub(super) fn follow(&mut self, frame: &Frame, source: &[i32], gains: &[i32]) {
        let size = source.len() / frame.parts;
        if self.size != size {
            self.size = size;
            self.lsf = Lsf::even(frame.lsf.order());
            self.gain = 0;
            self.seed = 3_176_576;
        }
        // At 8 and 12 kHz this leaves the latest ones. That is not to be heard, but the same as in libopus.
        self.last[..self.lsf.order()].fill(0);
        if frame.kind.signal() > 0 {
            return;
        }

        self.lsf.approach(&frame.lsf);
        let mut loudest = 0;
        for (part, &gain) in gains.iter().enumerate() {
            if gain > gains[loudest] {
                loudest = part;
            }
            self.gain += scale(gain - self.gain, 4634);
            // It may be up to 3 dB louder.
            if scale(self.gain, 46396) > gain {
                self.gain = gain;
            }
        }
        self.source.copy_within(..source.len() - size, size);
        self.source[..size].copy_from_slice(&source[loudest * size..][..size]);
    }

    /// Adds the noise to a sound that has some already, with this gain, Q16.
    pub(super) fn add(&mut self, sound: &mut [i16], gain: i32) {
        let gain = self.missing(gain);
        let mut mask = 255;
        while mask > sound.len() {
            mask /= 2;
        }
        let filter = self.lsf.filter();
        for sound in sound.chunks_mut(self.size) {
            let mut values = [0; MOST_PART];
            for value in &mut values[..sound.len()] {
                self.seed = random(self.seed);
                let place = self.seed.shr(24_u32).bitand(255).unsigned_abs() as usize;
                *value = self.source[place.bitand(mask)];
            }
            let mut noise = [0; MOST_PART];
            let noise = &mut noise[..sound.len()];
            filter.run(&mut self.last, &values, gain, noise);
            for (sample, noise) in sound.iter_mut().zip(noise) {
                *sample = sample.saturating_add(*noise);
            }
        }
    }

    /// The gain for what noise with this gain does not have yet: the root of the difference of the squares.
    fn missing(&self, gain: i32) -> i32 {
        if gain >= 1 << 21 || self.gain > 1 << 23 {
            let [all, there] = [self.gain, gain].map(|gain| gain.shr(16_u32) * gain.shr(16_u32));
            root(all - 32 * there).shl(16_u32)
        } else {
            let [all, there] = [self.gain, gain].map(|gain| scale(gain, gain));
            root(all - 32 * there).shl(8_u32)
        }
    }
}
