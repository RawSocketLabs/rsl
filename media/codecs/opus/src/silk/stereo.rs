//! Makes left and right from the middle and the side (RFC 6716 sections 4.2.7.1 and 4.2.8).

use core::iter;
use core::ops::Shl;

use super::fixed::{limit, low_half, round, scale};
use super::tables::{ANY_OF_3, ANY_OF_5, ONLY_MIDDLE, WEIGHT_PAIRS, WEIGHTS};
use super::{MOST_SAMPLES, Rate};
use crate::range::RangeDecoder;

/// The samples of a frame, after the last two of the frame before it.
pub(super) type Sound = [i16; 2 + MOST_SAMPLES];

/// How much of the middle is in the side, Q13: first of its low frequencies, and then of all.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Weights([i32; 2]);

/// What is kept from one frame for the next.
#[derive(Clone, Debug)]
pub(super) struct Mixer {
    /// The last two samples of the middle.
    middle: [i16; 2],

    /// The last two samples of the side.
    side: [i16; 2],

    /// The last weights.
    weights: Weights,
}

impl Weights {
    pub(super) fn read(range: &mut RangeDecoder) -> Self {
        let pair = range.symbol(&WEIGHT_PAIRS, 8);
        let [low, all] = [pair / 5, pair % 5].map(|third| {
            let index = usize::from(3 * third + range.symbol(&ANY_OF_3, 8));
            let [from, to] = [WEIGHTS[index], WEIGHTS[index + 1]].map(i32::from);
            // The middle of one of five parts.
            let part = i32::from(range.symbol(&ANY_OF_5, 8));
            from + scale(to - from, 6554) * (2 * part + 1)
        });
        Self([low - all, all])
    }

    /// Whether the side is left out, as it has nothing else than what the weights take from the middle.
    pub(super) fn read_only_middle(range: &mut RangeDecoder) -> bool {
        range.symbol(&ONLY_MIDDLE, 8) == 1
    }
}

impl Mixer {
    pub(super) const fn new() -> Self {
        Self {
            middle: [0; 2],
            side: [0; 2],
            weights: Weights([0; 2]),
        }
    }

    /// The last weights.
    pub(super) const fn weights(&self) -> Weights {
        self.weights
    }

    /// Forgets the side.
    pub(super) fn restart_side(&mut self) {
        self.side = [0; 2];
        self.weights = Weights::default();
    }

    /// Puts the last samples of the middle before those of this frame.
    pub(super) fn join(&mut self, middle: &mut Sound, len: usize) {
        swap_ends(&mut self.middle, middle, len);
    }

    /// Makes left from the middle and right from the side. Both are one sample late.
    pub(super) fn unmix(
        &mut self,
        sounds: &mut [Sound; 2],
        weights: Weights,
        rate: Rate,
        len: usize,
    ) {
        let [middle, side] = sounds;
        swap_ends(&mut self.middle, middle, len);
        swap_ends(&mut self.side, side, len);

        // The weights change over 8 ms.
        let time = 8 * i32::from(rate.khz());
        let [mut low, mut all] = self.weights.0;
        // Nearly the whole range at once does not fit, and turns around. An encoder does the same.
        let step = |from: i32, to: i32| {
            let distance = i32::from(low_half(to - from));
            round(distance * ((1 << 16) / time), 16)
        };
        let steps = [step(low, weights.0[0]), step(all, weights.0[1])];
        for (index, (middle, side)) in (0..time)
            .chain(iter::repeat(time))
            .zip(middle[..len + 2].windows(3).zip(&mut side[1..]))
        {
            if index < time {
                low += steps[0];
                all += steps[1];
            } else {
                [low, all] = weights.0;
            }
            let [before, now, after] = [middle[0], middle[1], middle[2]].map(i32::from);
            let lows = (before + 2 * now + after).shl(9_u32);
            let sum = i32::from(*side).shl(8_u32);
            let sum = sum
                .wrapping_add(scale(lows, low_half(low).into()))
                .wrapping_add(scale(now.shl(11_u32), low_half(all).into()));
            *side = limit(round(sum, 8));
        }
        self.weights = weights;

        for (middle, side) in middle[1..=len].iter_mut().zip(&mut side[1..=len]) {
            let [one, other] = [*middle, *side];
            *middle = one.saturating_add(other);
            *side = one.saturating_sub(other);
        }
    }
}

/// Puts the end of the last frame before this one, and keeps the end of this one.
fn swap_ends(last: &mut [i16; 2], sound: &mut Sound, len: usize) {
    sound[..2].copy_from_slice(last);
    last.copy_from_slice(&sound[len..len + 2]);
}
