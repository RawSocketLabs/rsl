//! Selecting one or two references (sections 5.11.25 and 8.3.2).

use super::block::Block;
use super::info::Near;
use super::motion::{Motion, NONE};
use super::{Pixel, Tile};
use crate::Inter;

/// The first of the three backward references (`BWDREF_FRAME`).
const BWDREF: u8 = 5;

/// How many times each reference occurs in the blocks above and to the left.
struct Counts([u8; 8]);

/// Chooses a context by comparing how often the two groups occur (`ref_count_ctx`).
fn compare(a: u8, b: u8) -> usize {
    usize::from(a >= b) + usize::from(a > b)
}

/// References 5 through 7 are the backward group, irrespective of actual display order.
fn backward(reference: u8) -> bool {
    (BWDREF..=7).contains(&reference)
}

fn same_direction(a: u8, b: u8) -> bool {
    backward(a) == backward(b)
}

impl Near {
    fn counts(&self) -> Counts {
        let mut counts = [0; 8];
        for block in self.above.iter().chain(&self.left) {
            for reference in block.motion().references {
                if reference != NONE {
                    counts[usize::from(reference)] += 1;
                }
            }
        }
        Counts(counts)
    }

    /// Context for using two references (`comp_mode`).
    fn pair_context(&self) -> usize {
        let back = |m: Motion| backward(m.references[0]);
        let single = |m: Motion| 2 + usize::from(back(m) || m.references[0] == 0);
        match (
            self.above.map(|b| b.motion()),
            self.left.map(|b| b.motion()),
        ) {
            (Some(a), Some(b)) => match (a.is_pair(), b.is_pair()) {
                (true, true) => 4,
                (false, false) => usize::from(back(a) != back(b)),
                (false, true) => single(a),
                (true, false) => single(b),
            },
            (Some(m), None) | (None, Some(m)) => {
                if m.is_pair() {
                    3
                } else {
                    usize::from(back(m))
                }
            }
            (None, None) => 1,
        }
    }

    /// Context for the directions of a pair (`comp_ref_type`).
    fn direction_context(&self) -> usize {
        let same = |m: Motion| same_direction(m.references[0], m.references[1]);
        let one = |m: Motion| {
            if m.is_pair() {
                1 + 2 * usize::from(same(m))
            } else {
                2
            }
        };
        match (
            self.above.map(|b| b.motion()),
            self.left.map(|b| b.motion()),
        ) {
            (Some(a), Some(b)) if a.references[0] == 0 => one(b),
            (Some(a), Some(b)) if b.references[0] == 0 => one(a),
            (Some(a), Some(b)) => {
                let alike = usize::from(same_direction(a.references[0], b.references[0]));
                match (a.is_pair(), b.is_pair()) {
                    (false, false) => 1 + 2 * alike,
                    (true, false) => {
                        if same(a) {
                            3 + alike
                        } else {
                            1
                        }
                    }
                    (false, true) => {
                        if same(b) {
                            3 + alike
                        } else {
                            1
                        }
                    }
                    (true, true) => match (same(a), same(b)) {
                        // Skip mode can supply [ALTREF2, ALTREF]. Only BWDREF itself counts here.
                        (true, true) => {
                            3 + usize::from(
                                (a.references[0] == BWDREF) == (b.references[0] == BWDREF),
                            )
                        }
                        (false, false) => 0,
                        _ => 2,
                    },
                }
            }
            (Some(m), None) | (None, Some(m)) if m.is_pair() => 4 * usize::from(same(m)),
            _ => 2,
        }
    }
}

impl<S: Pixel> Tile<'_, S> {
    /// Reference numbers of a block, one-based so that zero still denotes an intra prediction.
    pub(super) fn read_references(&mut self, inter: &Inter, block: &Block, near: &Near) -> [u8; 2] {
        if block.skip_mode
            && let Some(pair) = inter.skip_pair
        {
            return pair.map(|i| i + 1);
        }
        let segment = self.segment(block);
        if let Some(reference) = segment.reference {
            return [reference, NONE];
        }
        if segment.is_skipped || segment.is_global {
            return [1, NONE];
        }
        let symbols = &mut self.symbols;
        let cdfs = &mut self.cdfs.inter;
        let pair = inter.has_pairs
            && block.size.group() > 0
            && symbols.is(&mut cdfs.is_pair[near.pair_context()]);
        let Counts([_, last, second, third, gold, back, other, alt]) = near.counts();
        let later = compare(last + second + third + gold, back + other + alt);
        let oldest = compare(third, gold);
        if pair && !symbols.is(&mut cdfs.is_opposite[near.direction_context()]) {
            return if symbols.is(&mut cdfs.same[later][0]) {
                [BWDREF, 7]
            } else if !symbols.is(&mut cdfs.same[compare(second, third + gold)][1]) {
                [1, 2]
            } else {
                [1, 3 + u8::from(symbols.is(&mut cdfs.same[oldest][2]))]
            };
        }

        // A single reference and the two halves of an opposing pair have the same decision tree.
        let use_back = !pair && symbols.is(&mut cdfs.single[later][0]);
        let mut forward = || {
            let mut choose = |context: usize, step: usize| {
                let cdf = if pair {
                    &mut cdfs.forward[context][step]
                } else {
                    &mut cdfs.single[context][step + 2]
                };
                symbols.is(cdf)
            };
            if choose(compare(last + second, third + gold), 0) {
                3 + u8::from(choose(oldest, 2))
            } else {
                1 + u8::from(choose(compare(last, second), 1))
            }
        };
        let first = if use_back { 0 } else { forward() };
        if !pair && !use_back {
            return [first, NONE];
        }
        let mut choose = |context: usize, step: usize| {
            let cdf = if pair {
                &mut cdfs.backward[context][step]
            } else {
                &mut cdfs.single[context][1 + 4 * step]
            };
            symbols.is(cdf)
        };
        let second = if choose(compare(back + other, alt), 0) {
            7
        } else {
            BWDREF + u8::from(choose(compare(back, other), 1))
        };
        if pair {
            [first, second]
        } else {
            [second, NONE]
        }
    }
}
