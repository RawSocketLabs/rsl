//! Reads how far samples are from what was predicted (section 9.2.7).

use core::ops::Shr;

use crate::ErrorKind;
use crate::bits::Bits;
use crate::subframe::Sample;

/// Reads one number for each sample of `out` after the first `order`.
pub(crate) fn read<T: Sample>(
    bits: &mut Bits<'_>,
    out: &mut [T],
    order: usize,
) -> Result<(), ErrorKind> {
    let parameter_bits = match bits.take(2)? {
        0 => 4,
        1 => 5,
        _ => return Err(ErrorKind::Value("coding of the residual")),
    };
    let partitions = 1_usize << bits.take(4)?;
    let size = out.len() / partitions;
    if !out.len().is_multiple_of(partitions) || size <= order {
        return Err(ErrorKind::Value("partition order"));
    }

    let escape = u64::MAX.shr(64 - parameter_bits);
    for (index, part) in out.chunks_exact_mut(size).enumerate() {
        // The first one is short of the samples that are stored as they are.
        let part = if index == 0 { &mut part[order..] } else { part };
        let parameter = bits.take(parameter_bits)?;
        if parameter == escape {
            stored(bits, part)?;
        } else {
            #[expect(clippy::cast_possible_truncation, reason = "it is at most 30")]
            rice(bits, part, parameter as u32)?;
        }
    }
    Ok(())
}

/// Reads numbers that all have the same size, which comes first and can be 0.
fn stored<T: Sample>(bits: &mut Bits<'_>, part: &mut [T]) -> Result<(), ErrorKind> {
    #[expect(clippy::cast_possible_truncation, reason = "it has five bits")]
    let size = bits.take(5)? as u32;
    for value in part {
        *value = T::of(bits.signed(size)?);
    }
    Ok(())
}

/// Reads numbers in Rice codes, with `low` bits after the one of each.
fn rice<T: Sample>(bits: &mut Bits<'_>, part: &mut [T], low: u32) -> Result<(), ErrorKind> {
    for value in part {
        let folded = bits.rice(low)?;
        // It stands for -2^31, which is not allowed, or for anything beyond (section 9.2.7.3).
        if folded == u32::MAX {
            return Err(ErrorKind::Value("residual"));
        }
        *value = T::from(Bits::unfold(folded));
    }
    Ok(())
}
