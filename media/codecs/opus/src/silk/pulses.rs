//! What a frame is made from: a pulse for every sample, most of which are 0 (RFC 6716 section 4.2.7.8).

use core::iter;

use super::MOST_SAMPLES;
use super::frame::Kind;
use super::tables::{HALVES, LOW_BIT, PULSES, RATES, SIGNS};
use crate::range::RangeDecoder;

/// How many samples share a count of pulses.
const BLOCK: usize = 16;

/// The most blocks in a frame.
const MOST_BLOCKS: usize = MOST_SAMPLES / BLOCK;

/// The pulse of every sample.
pub(super) type Pulses = [i16; MOST_SAMPLES];

/// How many pulses a block has.
#[derive(Clone, Copy, Debug, Default)]
struct Count {
    /// How many there are without the low bits, from 0 to 16.
    pulses: u8,

    /// How many low bits each sample has besides, at most 10.
    bits: u8,
}

impl Count {
    fn read(range: &mut RangeDecoder, rate: usize) -> Self {
        /// Stands for one more low bit, and another count.
        const MORE: u8 = 17;

        let mut pulses = range.symbol(&PULSES[rate], 8);
        let mut bits = 0;
        while pulses == MORE {
            bits += 1;
            // After 10 bits the likelihoods are off by one, so that there are no more.
            pulses = range.symbol(&PULSES[9][usize::from(bits == 10)..], 8);
        }
        Self { pulses, bits }
    }
}

/// Reads the pulses of a frame that has this many samples.
pub(super) fn read(range: &mut RangeDecoder, kind: Kind, len: usize) -> Pulses {
    let mut pulses = [0; MOST_SAMPLES];
    let mut counts = [Count::default(); MOST_BLOCKS];
    // With 10 ms at 12 kHz, the last block goes on after the end.
    let counts = &mut counts[..len.div_ceil(BLOCK)];
    let (blocks, _) = pulses.as_chunks_mut::<BLOCK>();

    let rate = range.symbol(&RATES[usize::from(kind.is_voiced())], 8);
    counts.fill_with(|| Count::read(range, rate.into()));
    for (block, count) in blocks.iter_mut().zip(&*counts) {
        share(range, count.pulses, block);
    }
    for (block, count) in blocks.iter_mut().zip(&*counts) {
        if count.bits > 0 {
            for pulse in block {
                for _ in 0..count.bits {
                    *pulse = 2 * *pulse + i16::from(range.symbol(&LOW_BIT, 8));
                }
            }
        }
    }

    let signs = &SIGNS[kind.signal()][usize::from(kind.has_high_offset())];
    for (block, count) in blocks.iter_mut().zip(&*counts) {
        let positive = signs[usize::from(count.pulses.min(6))];
        for pulse in block.iter_mut().filter(|pulse| **pulse > 0) {
            if range.symbol(&[positive, 0], 8) == 0 {
                *pulse = -*pulse;
            }
        }
    }
    pulses
}

/// Shares out the pulses among samples, by how many go to the first half again and again.
fn share(range: &mut RangeDecoder, count: u8, samples: &mut [i16]) {
    if count == 0 {
        return;
    }
    if let [sample] = samples {
        *sample = count.into();
        return;
    }
    let (left, right) = samples.split_at_mut(samples.len() / 2);
    let start = usize::from(count) * (usize::from(count) + 1) / 2 - 1;
    let first = range.symbol(&HALVES[left.len().ilog2() as usize][start..], 8);
    for (count, half) in iter::zip([first, count - first], [left, right]) {
        share(range, count, half);
    }
}
