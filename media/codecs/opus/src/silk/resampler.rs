//! Brings sound to 48 kHz. The format leaves it to the decoder how, but not how late the sound may be (RFC 6716 section
//! 4.2.9). This is what the reference does.

use core::iter;
use core::ops::Shl;

use super::fixed::{limit, round, scale};
use super::tables::BETWEEN;
use super::{MOST_SAMPLES, Rate};

/// How many samples at twice the rate each sample is made from.
const TAPS: usize = 8;

/// The most samples it holds back.
const MOST_DELAY: usize = 7;

/// What each of those samples is multiplied with, at 12 places between two of them. Q15.
const FACTORS: [[i16; TAPS]; 12] = {
    let mut all = [[0; TAPS]; 12];
    let mut place = 0;
    while place < 12 {
        let mut tap = 0;
        while tap < TAPS / 2 {
            all[place][tap] = BETWEEN[place][tap];
            // The other half is the same, seen from the other side.
            all[11 - place][TAPS - 1 - tap] = BETWEEN[place][tap];
            tap += 1;
        }
        place += 1;
    }
    all
};

/// Brings the sound of one channel to 48 kHz.
#[derive(Clone, Debug)]
pub(super) struct Resampler {
    /// What the sound has now.
    rate: Rate,

    /// The last samples, which were held back so that all rates are as late.
    delay: [i16; MOST_DELAY],

    /// For the samples at twice the rate that are at the same time as those of the sound.
    even: AllPass,

    /// For those between them.
    odd: AllPass,

    /// The last samples at twice the rate.
    doubled: [i16; TAPS],
}

/// A filter that only delays the sound, some frequencies more than others. Q10.
#[derive(Clone, Debug, Default)]
struct AllPass([i32; 3]);

impl Resampler {
    pub(super) const fn new(rate: Rate) -> Self {
        Self {
            rate,
            delay: [0; MOST_DELAY],
            even: AllPass([0; 3]),
            odd: AllPass([0; 3]),
            doubled: [0; TAPS],
        }
    }

    /// Goes on with this sound, which `out` has the right size for.
    pub(super) fn run(&mut self, sound: &[i16], out: &mut [f32], gain: f32) {
        const EVEN: [i32; 3] = [1746, 14986, 39083];
        const ODD: [i32; 3] = [6854, 25769, 55542];

        let delay = match self.rate {
            Rate::Narrow => 0,
            Rate::Medium => 4,
            Rate::Wide => 7,
        };
        let (now, later) = sound.split_at(sound.len() - delay);
        let mut all = [0; TAPS + 2 * MOST_SAMPLES];
        all[..TAPS].copy_from_slice(&self.doubled);
        let (pairs, _) = all[TAPS..].as_chunks_mut();
        for ([even, odd], sample) in iter::zip(pairs, self.delay[..delay].iter().chain(now)) {
            *even = self.even.next(*sample, EVEN);
            *odd = self.odd.next(*sample, ODD);
        }
        self.delay[..delay].copy_from_slice(later);
        self.doubled
            .copy_from_slice(&all[2 * sound.len()..][..TAPS]);

        let khz = usize::from(self.rate.khz());
        let gain = gain / 32768.0;
        for (index, out) in out.iter_mut().enumerate() {
            // In 24ths of a sample at twice the rate.
            let place = index * khz;
            let sum = iter::zip(&all[place / 24..][..TAPS], &FACTORS[place % 24 / 2])
                .map(|(sample, factor)| i32::from(*sample) * i32::from(*factor))
                .sum::<i32>();
            *out = f32::from(limit(round(sum, 15))) * gain;
        }
    }
}

impl AllPass {
    fn next(&mut self, sample: i16, factors: [i32; 3]) -> i16 {
        let mut value = i32::from(sample).shl(10_u32);
        for (last, factor) in self.0.iter_mut().zip(factors) {
            let part = scale(value.wrapping_sub(*last), factor);
            let next = last.wrapping_add(part);
            *last = value.wrapping_add(part);
            value = next;
        }
        limit(round(value, 10))
    }
}
