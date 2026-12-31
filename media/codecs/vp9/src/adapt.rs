//! Backward adaptation. Only the two adaptive branches of the token tree are counted,
//! separately from the end-of-block decision (sections 8.4 and 9.3.4).

use crate::boolean::Boolean;
use crate::probabilities::Probabilities;
use crate::{Error, FrameKind};

/// Counts on the two branches of a decision. The two chroma planes share a model,
/// so at the largest 4:4:4 dimensions a count can exceed 32 bits.
#[derive(Clone, Copy, Default)]
pub(super) struct Counts([u64; 2]);

impl Counts {
    pub(super) fn read(&mut self, b: &mut Boolean<'_>, p: u8) -> Result<bool, Error> {
        let bit = b.read(p)?;
        self.record(bit);
        Ok(bit)
    }

    /// Count inferred decisions too, even if an edge shortened the tree.
    pub(super) fn record(&mut self, bit: bool) {
        self.0[usize::from(bit)] += 1;
    }

    /// The count saturates for the weight only. Use every observation for the estimate.
    fn merged(self, prior: u8, saturation: u64, weight: u64) -> u8 {
        let total = self.0[0] + self.0[1];
        if total == 0 {
            return prior;
        }
        let estimate = ((self.0[0] * 256 + total / 2) / total).clamp(1, 255);
        let factor = weight * total.min(saturation) / saturation;
        let value = u64::from(prior) * (256 - factor) + estimate * factor;
        ((value + 128) >> 8).to_le_bytes()[0]
    }
}

/// Counts accumulated across all the tiles of one picture.
pub(super) type Observed = Probabilities<Counts>;

/// Merge a table of any of the dimensions used by section 10.5.
trait Merge {
    /// The same table with one probability per node.
    type Values;

    fn merge(&self, values: &mut Self::Values, saturation: u64, weight: u64);
}

impl Merge for Counts {
    type Values = u8;

    fn merge(&self, value: &mut u8, saturation: u64, weight: u64) {
        *value = self.merged(*value, saturation, weight);
    }
}

impl<T: Merge, const N: usize> Merge for [T; N] {
    type Values = [T::Values; N];

    fn merge(&self, values: &mut Self::Values, saturation: u64, weight: u64) {
        for (counts, out) in self.iter().zip(values) {
            counts.merge(out, saturation, weight);
        }
    }
}

impl Observed {
    /// Start from the saved probabilities, before this frame's header updates.
    /// On an intra frame, the forward updates to transform and skip remain in force.
    pub(super) fn adapt(
        &self,
        prior: &Probabilities,
        current: &mut Probabilities,
        kind: FrameKind,
        after_key: bool,
    ) {
        if let FrameKind::Inter(inter) = kind {
            current.clone_from(prior);
            self.tx.merge(&mut current.tx, 20, 128);
            self.skip.merge(&mut current.skip, 20, 128);
            self.inter_mode.merge(&mut current.inter_mode, 20, 128);
            self.filter.merge(&mut current.filter, 20, 128);
            self.is_inter.merge(&mut current.is_inter, 20, 128);
            self.compound.merge(&mut current.compound, 20, 128);
            self.single_reference
                .merge(&mut current.single_reference, 20, 128);
            self.compound_reference
                .merge(&mut current.compound_reference, 20, 128);
            self.luma.merge(&mut current.luma, 20, 128);
            self.chroma.merge(&mut current.chroma, 20, 128);
            self.partition.merge(&mut current.partition, 20, 128);
            self.joint.merge(&mut current.joint, 20, 128);
            self.sign.merge(&mut current.sign, 20, 128);
            self.class.merge(&mut current.class, 20, 128);
            self.small.merge(&mut current.small, 20, 128);
            self.bits.merge(&mut current.bits, 20, 128);
            self.small_fraction
                .merge(&mut current.small_fraction, 20, 128);
            self.fraction.merge(&mut current.fraction, 20, 128);
            if inter.is_precise {
                self.small_precise
                    .merge(&mut current.small_precise, 20, 128);
                self.precise.merge(&mut current.precise, 20, 128);
            }
        } else {
            current.coefficient = prior.coefficient;
        }
        let weight = if matches!(kind, FrameKind::Inter(_)) && after_key {
            128
        } else {
            112
        };
        self.coefficient.merge(&mut current.coefficient, 24, weight);
    }
}

/// Read a tree with one node per probability. Nonpositive entries are negated leaves.
pub(super) fn tree<const N: usize>(
    b: &mut Boolean<'_>,
    paths: &[[i8; 2]; N],
    p: &[u8; N],
    counts: &mut [Counts; N],
) -> Result<u8, Error> {
    let mut node = 0;
    loop {
        let bit = counts[node].read(b, p[node])?;
        let next = paths[node][usize::from(bit)];
        if next <= 0 {
            return Ok(next.unsigned_abs());
        }
        node = usize::from(next.cast_unsigned());
    }
}

/// Read a linear tree in which each one advances to the next node.
pub(super) fn chain(b: &mut Boolean<'_>, row: &[u8], counts: &mut [Counts]) -> Result<u8, Error> {
    let mut n = 0;
    for (&p, count) in row.iter().zip(counts) {
        if !count.read(b, p)? {
            break;
        }
        n += 1;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::{Counts, Observed};
    use crate::defaults::INITIAL;

    #[test]
    fn the_weight_saturates_but_the_counts_do_not() {
        assert_eq!(Counts([0, 0]).merged(51, 24, 112), 51);
        assert_eq!(Counts([24, 0]).merged(128, 24, 112), 184);
        assert_eq!(Counts([1 << 34, 1 << 33]).merged(128, 24, 112), 147);
        assert_eq!(Counts([0, 20]).merged(255, 20, 128), 128);
    }

    #[test]
    fn intra_adaptation_keeps_forward_transform_and_skip_updates() {
        let mut next = INITIAL;
        next.tx[1][0][0] = 17;
        next.skip[0] = 3;
        next.coefficient[0][0][0][0][0][0] = 255;
        Observed::default().adapt(&INITIAL, &mut next, crate::FrameKind::Key, false);
        assert_eq!(next.coefficient, INITIAL.coefficient);
        assert_eq!(next.tx[1][0][0], 17);
        assert_eq!(next.skip[0], 3);
    }
}
