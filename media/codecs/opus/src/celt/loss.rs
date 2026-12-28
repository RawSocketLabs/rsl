//! What takes the place of a frame that is missing.
//!
//! No standard says what that is, and this does what libopus 1.6 does. For 100 ms, the last period of the sound is
//! repeated. After that, or if too little is known of the sound, there is noise that gets quieter, down to the level of
//! what was always there in the background.

use core::array;
use core::ops::Range;

use super::energy::Levels;
use super::filter::{HISTORY, Lane};
use super::mdct::WINDOW;
use super::period::{self, energy, product};
use super::{MOST_CHANNELS, OVERLAP};
use crate::math::{float, scale};

/// What the frames that are missing need to know of those before them.
#[derive(Clone, Debug)]
pub(super) struct Loss {
    /// How long nothing has come, in steps of 2.5 ms.
    duration: i32,

    /// Whether there was a frame since the last noise that did not come right after a missing one. Without that, what
    /// is repeated could be noise.
    is_known: bool,

    /// What the last frame repeated, if it was missing and did.
    repetition: Option<Repetition>,

    /// How loud each band was at least for some time.
    background: Levels,
}

/// The last period of a sound, to be repeated.
///
/// It is not the sound itself that is, but only what each sample differs by from a guess that is made of those before
/// it. With the guesses added again, there is no jump where the first period starts.
#[derive(Clone, Debug)]
pub(super) struct Repetition {
    /// How many samples it has.
    period: usize,

    /// For each channel.
    guesses: [Guess<24>; MOST_CHANNELS],

    /// Whether the last frame had it too.
    is_old: bool,
}

/// Guesses a sample from those before it: how much of each goes into it, the last one first.
#[derive(Clone, Copy, Debug)]
pub(super) struct Guess<const COUNT: usize>([f32; COUNT]);

/// How many of the last samples the guesses are made for.
const RECENT: usize = 1024;

impl Loss {
    pub(super) const fn new() -> Self {
        Self {
            duration: 0,
            is_known: false,
            repetition: None,
            background: Levels::USUAL,
        }
    }

    /// What the next frame repeats, which lasts `steps` times 2.5 ms and is missing. If it is nothing, there has to be
    /// noise, for which `levels` of these bands become lower.
    pub(super) fn next(
        &mut self,
        lanes: &[Lane],
        levels: &mut Levels,
        bands: &Range<usize>,
        steps: i32,
    ) -> Option<&Repetition> {
        let is_first = self.duration == 0;
        // Like libopus, this never repeats the bands above 8 kHz in hybrid mode.
        let is_noise = self.duration >= 40 || !self.is_known || bands.start > 0;
        self.duration = (self.duration + steps).min(10_000);
        if is_noise {
            self.is_known = false;
            self.repetition = None;
            let step = if is_first { 1.5 } else { 0.5 };
            levels.lower(lanes.len(), bands, step, &self.background);
            return None;
        }
        if let Some(repetition) = &mut self.repetition {
            repetition.is_old = true;
        } else {
            self.repetition = Some(Repetition::new(lanes));
        }
        self.repetition.as_ref()
    }

    /// Notes that the next frame is there.
    pub(super) const fn start(&mut self) {
        if self.duration == 0 {
            self.is_known = true;
        }
    }

    /// How many frames of `steps` times 2.5 ms are missing before the one that is read, if any time is.
    pub(super) fn frames(&self, steps: i32) -> Option<i32> {
        (self.duration > 0).then(|| (self.duration / steps).min(10))
    }

    /// Notes what a frame had that was there and lasted `steps` times 2.5 ms.
    pub(super) fn end(&mut self, levels: &Levels, steps: i32) {
        // The background can become louder by 2.4 dB a second.
        let most = 0.001 * float((self.duration + steps).min(160));
        self.background = self
            .background
            .with(levels, |background, level| (background + most).min(level));
        self.duration = 0;
        self.repetition = None;
    }
}

impl Repetition {
    fn new(lanes: &[Lane]) -> Self {
        let mut guesses = [Guess([0.0; 24]); MOST_CHANNELS];
        for (guess, lane) in guesses.iter_mut().zip(lanes) {
            let mut sound = [0.0; RECENT];
            sound.copy_from_slice(&lane.history()[HISTORY - RECENT..]);
            for (index, part) in WINDOW.into_iter().enumerate() {
                sound[index] *= part;
                sound[RECENT - 1 - index] *= part;
            }
            *guess = Guess::new(&sound);
        }
        Self {
            period: period::find(lanes),
            guesses,
            is_old: false,
        }
    }

    /// Fills all of `sound` after the first [`HISTORY`] samples, which are those that came before.
    pub(super) fn extend(&self, channel: usize, sound: &mut [f32]) {
        let guess = &self.guesses[channel];
        let (history, new) = sound.split_at_mut(HISTORY);
        // Two periods tell whether the sound gets quieter, or as much of them as there is.
        let half = self.period.min(RECENT / 2);
        let mut rest = [0.0; RECENT];
        let rest = &mut rest[..2 * half];
        for (index, rest) in (HISTORY - 2 * half..).zip(&mut *rest) {
            *rest = history[index] - guess.next(&history[..index]);
        }
        let (early, late) = rest.split_at(half);
        let [early, late] = [early, late].map(|rest| 1.0 + energy(rest));
        let decay = libm::sqrtf(late.min(early) / early);

        let repeated = &rest[2 * half - self.period..];
        let last = &history[HISTORY - self.period..];
        let mut gain = if self.is_old { 0.8 * decay } else { decay };
        let mut expected = 0.0;
        for new in new.chunks_mut(self.period) {
            for (new, value) in new.iter_mut().zip(repeated) {
                *new = gain * value;
            }
            gain *= decay;
            expected += energy(&last[..new.len()]);
        }
        for index in HISTORY..sound.len() {
            sound[index] += guess.next(&sound[..index]);
        }

        // It can become far louder than it was, or even something that is no number, which is not less than any.
        let new = &mut sound[HISTORY..];
        let actual = energy(new);
        let is_fine = 0.2 * actual < expected;
        if !is_fine {
            new.fill(0.0);
        } else if expected < actual {
            let ratio = libm::sqrtf((expected + 1.0) / (actual + 1.0));
            let (start, end) = new.split_at_mut(OVERLAP);
            for (sample, part) in start.iter_mut().zip(WINDOW) {
                *sample *= 1.0 - part * (1.0 - ratio);
            }
            scale(end, ratio);
        }
    }
}

impl<const COUNT: usize> Guess<COUNT> {
    /// What suits this sound best (the method of Levinson and Durbin).
    pub(super) fn new(sound: &[f32]) -> Self {
        // As if there was some noise as well, 40 dB below the sound.
        let first = 1.0001 * energy(sound);
        let others: [f32; COUNT] = array::from_fn(|index| {
            let lag = index + 1;
            let value = product(&sound[lag..], sound);
            let part = 0.008 * float(i32::try_from(lag).unwrap_or(i32::MAX));
            value - value * part * part
        });

        let mut parts = [0.0; COUNT];
        let mut error = first;
        for index in 0..COUNT {
            // There is nothing to gain if the guesses are good already, or if there is no sound.
            let is_done = if index == 0 {
                first <= 1e-10
            } else {
                error <= 0.001 * first
            };
            if is_done {
                break;
            }
            let guessed = others[..index].iter().rev().zip(&parts);
            let guessed = guessed.fold(0.0, |sum, (value, part)| sum + part * value);
            let part = (others[index] - guessed) / error;
            parts[index] = part;
            for low in 0..index.div_ceil(2) {
                let high = index - 1 - low;
                let (one, other) = (parts[low], parts[high]);
                parts[low] = one - part * other;
                parts[high] = other - part * one;
            }
            error -= part * part * error;
        }
        Self(parts)
    }

    /// The sample after these.
    fn next(&self, sound: &[f32]) -> f32 {
        let last = sound.iter().rev().zip(&self.0);
        last.fold(0.0, |sum, (value, part)| sum + part * value)
    }

    /// How much of each sample goes into a guess.
    pub(super) const fn parts(&self) -> &[f32; COUNT] {
        &self.0
    }
}
