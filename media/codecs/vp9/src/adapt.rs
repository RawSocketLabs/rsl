//! Backward adaptation. Only the two adaptive branches of the token tree are counted,
//! separately from the end-of-block decision (sections 8.4 and 9.3.4).

use crate::Error;
use crate::boolean::Boolean;
use crate::probabilities::{Coefficients, Probabilities};

/// Counts on the two branches of a decision. The two chroma planes share a model,
/// so at the largest 4:4:4 dimensions a count can exceed 32 bits.
#[derive(Clone, Copy, Default)]
pub(super) struct Counts([u64; 2]);

impl Counts {
    pub(super) fn read(&mut self, b: &mut Boolean<'_>, p: u8) -> Result<bool, Error> {
        let bit = b.read(p)?;
        self.0[usize::from(bit)] += 1;
        Ok(bit)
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
#[derive(Default)]
pub(super) struct Observed {
    /// End of block, nonzero and magnitude greater than one.
    pub(super) coefficient: Coefficients<Counts>,
}

impl Observed {
    /// Start from the saved probabilities, before this frame's header updates.
    /// On an intra frame, the forward updates to transform and skip remain in force.
    pub(super) fn adapt(&self, prior: &Probabilities, current: &mut Probabilities) {
        let old = prior.coefficient.as_flattened().as_flattened();
        let result = current.coefficient.as_flattened_mut().as_flattened_mut();
        let counts = self.coefficient.as_flattened().as_flattened();
        for ((from, to), observed) in old.iter().zip(result).zip(counts) {
            let old = from.as_flattened().as_flattened();
            let new = to.as_flattened_mut().as_flattened_mut();
            let taken = observed.as_flattened().as_flattened();
            for ((&p, out), &n) in old.iter().zip(new).zip(taken) {
                *out = n.merged(p, 24, 112);
            }
        }
    }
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
        Observed::default().adapt(&INITIAL, &mut next);
        assert_eq!(next.coefficient, INITIAL.coefficient);
        assert_eq!(next.tx[1][0][0], 17);
        assert_eq!(next.skip[0], 3);
    }
}
