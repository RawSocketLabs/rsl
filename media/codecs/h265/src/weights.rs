//! Explicit weighted prediction (sections 7.3.6.3 and 7.4.7.3).

use alloc::vec::Vec;

use crate::bits::Bits;
use crate::{Error, SequenceSet};

/// One component's prediction weight and offset after applying defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Weight {
    /// Numerator of the weight.
    pub factor: i16,

    /// Additive offset before scaling to the output bit depth.
    pub offset: i16,
}

/// Prediction parameters for active references, in list order.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Weights {
    /// Base-two logarithms of the luma and chroma denominators.
    pub denominators: [u8; 2],

    /// For each list, weights of Y, Cb and Cr for each active reference.
    /// A component without an explicit weight uses unit gain and zero offset.
    pub lists: [Vec<[Weight; 3]>; 2],
}

impl Weights {
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        seq: &SequenceSet,
        active: [u8; 2],
        chroma: bool,
    ) -> Result<Self, Error> {
        let luma = bits.small(7, "luma_log2_weight_denom")?;
        let color = if chroma {
            let delta = bits.signed(-7, 7, "delta_chroma_log2_weight_denom")?;
            luma.checked_add_signed(delta)
                .filter(|&n| n <= 7)
                .ok_or(Error::Value("ChromaLog2WeightDenom"))?
        } else {
            luma
        };
        let precision = seq.range.is_some_and(|r| r.high_precision_offsets);
        let half = |depth: u8| if precision { 1_i32 << (depth - 1) } else { 128 };
        let mut lists = [Vec::new(), Vec::new()];
        let mut total = 0;
        for (list, count) in lists.iter_mut().zip(active) {
            let mut flags = [[false; 2]; 15];
            let flags = &mut flags[..usize::from(count)];
            for pair in &mut *flags {
                pair[0] = bits.flag()?;
                total += u8::from(pair[0]);
            }
            if chroma {
                for pair in &mut *flags {
                    pair[1] = bits.flag()?;
                    total += 2 * u8::from(pair[1]);
                }
            }
            if total > 24 {
                return Err(Error::Value("sumWeightFlags"));
            }
            list.reserve(usize::from(count));
            for &[has_luma, has_chroma] in &*flags {
                let mut entry = [Weight::unit(luma), Weight::unit(color), Weight::unit(color)];
                if has_luma {
                    let factor = Self::factor(bits, luma)?;
                    let offset = Self::offset(bits, half(seq.luma_bits))?;
                    entry[0] = Weight::new(factor, offset)?;
                }
                if has_chroma {
                    let range = half(seq.chroma_bits);
                    for w in &mut entry[1..] {
                        let factor = Self::factor(bits, color)?;
                        let delta = Self::offset(bits, 4 * range)?;
                        let offset = (range + delta - ((range * i32::from(factor)) >> color))
                            .clamp(-range, range - 1);
                        *w = Weight::new(factor, offset)?;
                    }
                }
                list.push(entry);
            }
        }
        Ok(Self {
            denominators: [luma, color],
            lists,
        })
    }

    fn factor(bits: &mut Bits<'_>, denom: u8) -> Result<i16, Error> {
        let delta = bits.signed(-128, 127, "delta_weight")?;
        Ok((1_i16 << denom) + i16::from(delta))
    }

    fn offset(bits: &mut Bits<'_>, half: i32) -> Result<i32, Error> {
        let value = bits.se()?;
        if !(-half..half).contains(&value) {
            return Err(Error::Value("prediction offset"));
        }
        Ok(value)
    }
}

impl Weight {
    fn new(factor: i16, offset: i32) -> Result<Self, Error> {
        Ok(Self {
            factor,
            offset: i16::try_from(offset).map_err(|_| Error::Value("prediction offset"))?,
        })
    }

    fn unit(denom: u8) -> Self {
        Self {
            factor: 1 << denom,
            offset: 0,
        }
    }
}
