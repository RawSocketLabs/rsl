//! Integer inverse quantization, transforms and residual prediction (8.6).

use super::Transform;
use super::residual::Residual;
use crate::{ScalingLists, SequenceSet};

/// The integer cosine basis repeats by reflection and negation. The first
/// column fixes all 1024 entries of equations 8-319 and 8-321.
const COSINE: [[i16; 32]; 32] = {
    let first: [i16; 32] = [
        64, 90, 90, 90, 89, 88, 87, 85, 83, 82, 80, 78, 75, 73, 70, 67, 64, 61, 57, 54, 50, 46, 43,
        38, 36, 31, 25, 22, 18, 13, 9, 4,
    ];
    let mut rows = [[0; 32]; 32];
    let mut k = 0;
    while k < 32 {
        let mut j = 0;
        while j < 32 {
            let mut phase = k * (2 * j + 1) % 128;
            if phase > 64 {
                phase = 128 - phase;
            }
            rows[k][j] = if phase > 32 {
                -first[64 - phase]
            } else {
                first[phase]
            };
            j += 1;
        }
        k += 1;
    }
    rows
};

/// Alternate 4×4 basis for luma intra prediction (8-316).
const SINE: [[i16; 4]; 4] = [
    [29, 55, 74, 84],
    [74, 74, 0, -74],
    [84, -29, -74, 55],
    [55, -84, 74, -29],
];

/// One column or row. For high bit depths even the first pass can
/// exceed a signed 32-bit accumulator. Skip zero input frequencies.
fn pass(data: &mut [i32], stride: usize, n: usize, sine: bool, shift: u8, limit: Option<i64>) {
    let mut sums = [0i64; 32];
    for k in 0..n {
        let value = data[k * stride];
        if value == 0 {
            continue;
        }
        let basis: &[i16] = if sine {
            &SINE[k]
        } else {
            &COSINE[k * (32 / n)][..n]
        };
        for (sum, &weight) in sums.iter_mut().zip(basis) {
            *sum += i64::from(value) * i64::from(weight);
        }
    }
    for (x, sum) in sums[..n].iter().enumerate() {
        let rounded = (sum + (1 << (shift - 1))) >> shift;
        let value = limit.map_or(rounded, |m| rounded.clamp(-m, m - 1));
        data[x * stride] = i32::try_from(value).expect("bounded inverse transform");
    }
}

impl Transform {
    /// Convert a packed square of coefficients to residual samples in place.
    pub(super) fn inverse(
        self,
        sequence: &SequenceSet,
        scaling: Option<&ScalingLists>,
        qp: u8,
        residual: Residual,
        values: &mut [i32],
    ) {
        let n = self.area.side();
        let values = &mut values[..n * n];
        let range = self.range(sequence);
        let limit = 1i64 << range;
        let depth = self.depth(sequence);
        let log = self.area.log;
        if !self.bypass {
            let shift = depth + log + 10 - range;
            let factor = [40i64, 45, 51, 57, 64, 72][usize::from(qp % 6)] << (qp / 6);
            let matrix = self.component.to_le_bytes()[0] + 3 * u8::from(self.mode.is_none());
            let lists = scaling.filter(|_| !residual.skip || n == 4);
            for (i, v) in values.iter_mut().enumerate() {
                if *v == 0 {
                    continue;
                }
                let m = lists.map_or(16, |lists| {
                    let x = (i % n).to_le_bytes()[0];
                    let y = (i / n).to_le_bytes()[0];
                    lists
                        .factor(log, matrix, x, y)
                        .expect("transform coordinates")
                });
                let scaled = (i64::from(*v) * factor * i64::from(m) + (1 << (shift - 1))) >> shift;
                *v = i32::try_from(scaled.clamp(-limit, limit - 1))
                    .expect("at most 22 magnitude bits");
            }
            let shift = if sequence.range.is_some_and(|r| r.extended_precision) {
                (20 - depth).max(11)
            } else {
                20 - depth
            };
            if residual.skip {
                for v in values.iter_mut() {
                    let scaled = ((i64::from(*v) << (5 + log)) + (1 << (shift - 1))) >> shift;
                    *v = i32::try_from(scaled).expect("bounded transform skip");
                }
            } else {
                let sine = n == 4 && self.component == 0 && self.mode.is_some();
                for x in 0..n {
                    pass(&mut values[x..], n, n, sine, 7, Some(limit));
                }
                for row in values.chunks_exact_mut(n) {
                    pass(row, 1, n, sine, shift, None);
                }
                return;
            }
        }
        if n == 4
            && self.mode.is_some()
            && sequence.range.is_some_and(|r| r.transform_skip_rotation)
        {
            values.reverse();
        }
        if let Some(step) = residual.predictor {
            for i in step..n * n {
                if step != 1 || i % n != 0 {
                    values[i] += values[i - step];
                }
            }
        }
    }

    /// Only full-resolution chroma can refer to a luma residual.
    pub(super) fn cross(
        self,
        sequence: &SequenceSet,
        scale: i32,
        luma: &[i32],
        values: &mut [i32],
    ) {
        let limit = 1i64 << sequence.chroma_bits;
        let count = self.area.side().pow(2);
        for (v, &y) in values[..count].iter_mut().zip(luma) {
            // Some 16-bit RExt streams exceed the coefficient range after
            // inverse transformation. Retain full precision through the
            // sum. Larger corrections always saturate at sample addition.
            let y = (i64::from(y) << sequence.chroma_bits) >> sequence.luma_bits;
            let corrected = i64::from(*v) + ((i64::from(scale) * y) >> 3);
            *v = i32::try_from(corrected.clamp(-limit, limit)).expect("up to 16-bit samples");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dc_and_first_ac_basis_have_different_symmetries() {
        let mut v = [128, 0, 0, 0];
        pass(&mut v, 1, 4, false, 7, None);
        assert_eq!(v, [64; 4]);
        let mut v = [0, 128, 0, 0];
        pass(&mut v, 1, 4, false, 7, None);
        assert_eq!(v, [83, 36, -36, -83]);
        let mut v = [128, 0, 0, 0];
        pass(&mut v, 1, 4, true, 7, None);
        assert_eq!(v, [29, 55, 74, 84]);
    }

    #[test]
    fn first_pass_clips_after_rounding_at_extended_precision() {
        let mut v = [(1 << 22) - 1; 32];
        pass(&mut v, 1, 32, false, 7, Some(1 << 22));
        assert_eq!(v[0], (1 << 22) - 1);
        assert_eq!(v[1], -(1 << 22));
    }
}
