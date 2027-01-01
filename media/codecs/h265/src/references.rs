//! Reference picture sets, sections 7.3.7 and 7.4.8.

use alloc::vec::Vec;

use crate::Error;
use crate::bits::Bits;

/// A short-term reference picture relative to the current picture.
/// Unused entries remain available for reference by a later picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ShortTerm {
    /// Difference in picture order count, negative for an earlier picture.
    pub delta: i32,

    /// Whether the current picture can refer to this one.
    pub used: bool,
}

/// A long-term reference candidate stored in the sequence parameter set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct LongTerm {
    /// Low bits of the picture order count (`lt_ref_pic_poc_lsb_sps`).
    pub poc_lsb: u16,

    /// Whether a picture selecting this entry uses it for prediction.
    pub used: bool,
}

/// The prediction fields not recoverable from the derived deltas.
/// Together with those deltas these distinguish all inline encodings
/// when checking the same-picture constraint in 7.4.8.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Predicted {
    /// Which earlier set supplies the input deltas.
    distance: usize,

    /// Signed delta applied to every input, including the extra zero.
    shift: i32,

    /// Use flag for the entry shifted to zero, if kept. Every other
    /// retained entry already appears in the derived set.
    zero: Option<bool>,
}

impl ShortTerm {
    /// In the sequence set a prediction uses the immediately preceding
    /// set. A slice header can select any of the sequence's sets.
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        previous: &[Vec<Self>],
        limit: u8,
        in_slice: bool,
    ) -> Result<(Vec<Self>, Option<Predicted>), Error> {
        if !previous.is_empty() && bits.flag()? {
            let distance = if in_slice { bits.ue()? as usize } else { 0 };
            let source = previous
                .iter()
                .rev()
                .nth(distance)
                .ok_or(Error::Value("delta_idx_minus1"))?;
            let (entries, syntax) = Self::predict(bits, source, distance)?;
            return Ok((entries, Some(syntax)));
        }

        let negative = bits.small(limit, "num_negative_pics")?;
        let positive = bits.small(limit - negative, "num_positive_pics")?;
        let mut entries = Vec::with_capacity(usize::from(negative + positive));
        for (count, sign) in [(negative, -1), (positive, 1)] {
            let mut delta = 0;
            for _ in 0..count {
                delta += sign * Self::step(bits, "delta_poc_minus1")?;
                entries.push(Self {
                    delta,
                    used: bits.flag()?,
                });
            }
        }
        Ok((entries, None))
    }

    /// Each step is at most 32768. A set starts with at most fifteen,
    /// then there can be up to 64 successive predictions.
    fn step(bits: &mut Bits<'_>, field: &'static str) -> Result<i32, Error> {
        Ok(i32::try_from(bits.limited(32767, field)?).map_err(|_| Error::Value(field))? + 1)
    }

    // Unlike the explicitly signalled counts, an intermediate predicted
    // candidate need not fit the picture buffer. Only a slice selecting
    // it has to fit (7.4.7.1). Each prediction adds at most one entry.
    fn predict(
        bits: &mut Bits<'_>,
        source: &[Self],
        distance: usize,
    ) -> Result<(Vec<Self>, Predicted), Error> {
        let sign = if bits.flag()? { -1 } else { 1 };
        let shift = sign * Self::step(bits, "abs_delta_rps_minus1")?;
        let mut entries = Vec::with_capacity(source.len() + 1);
        let mut zero = None;

        // One more pair of flags describes the shift itself. A zero result
        // names the current picture and is excluded even if the flags were set.
        for base in source.iter().map(|entry| entry.delta).chain([0]) {
            let used = bits.flag()?;
            let keep = used || bits.flag()?;
            let delta = base + shift;
            if delta == 0 {
                zero = keep.then_some(used);
            } else if keep {
                entries.push(Self { delta, used });
            }
        }

        // Prediction can move entries across zero. Restore the order in
        // which the next set's flags address them (equations 7-61 and 7-62).
        entries.sort_unstable_by_key(|entry| (entry.delta > 0, entry.delta.unsigned_abs()));
        Ok((
            entries,
            Predicted {
                distance,
                shift,
                zero,
            },
        ))
    }
}
