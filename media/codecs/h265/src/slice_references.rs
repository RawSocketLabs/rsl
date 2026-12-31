//! The short- and long-term reference picture sets selected by one slice.

use alloc::vec::Vec;

use crate::bits::Bits;
use crate::{Error, LongTerm, SequenceSet, ShortTerm};

/// The references selected by a slice, including pictures retained for
/// later use. Picture order counts are relative to the current picture.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct References {
    /// Index when the whole short-term set was taken from the SPS.
    pub short_term_index: Option<u8>,

    /// Short-term deltas, nearest negative first, then nearest positive.
    pub short_term: Vec<ShortTerm>,

    /// Long-term entries in slice header order.
    pub long_term: Vec<LongReference>,

    /// Inline prediction syntax for comparing independently coded slices.
    predicted: Option<crate::references::Predicted>,
}

/// One selected long-term reference picture (7.4.7.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct LongReference {
    /// Index when the low bits and use flag came from the SPS.
    pub index: Option<u8>,

    /// Low bits of the picture order count.
    pub poc_lsb: u16,

    /// Whether the current picture uses this reference.
    pub used: bool,

    /// Accumulated `DeltaPocMsbCycleLt`. When absent, match only the
    /// low bits. An explicit zero instead selects the current cycle.
    pub cycles: Option<u32>,
}

impl References {
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        seq: &SequenceSet,
        limit: u8,
        poc: u16,
    ) -> Result<Self, Error> {
        let candidates = &seq.short_term;
        let (short_term_index, short_term, predicted) = if bits.flag()? {
            let id = bits.choice(candidates.len(), "short_term_ref_pic_set_idx")?;
            (Some(id), candidates[usize::from(id)].clone(), None)
        } else {
            let (entries, prediction) = ShortTerm::read(bits, candidates, limit, true)?;
            (None, entries, prediction)
        };

        // The SPS may use larger intermediate predictions. Its selected
        // set must fit this temporal sublayer, including unused entries.
        let remaining = usize::from(limit)
            .checked_sub(short_term.len())
            .ok_or(Error::Value("NumDeltaPocs"))?;
        let long_term = if let Some(choices) = &seq.long_term {
            LongReference::read(bits, choices, seq.poc_bits, remaining)?
        } else {
            Vec::new()
        };

        // Compare relative to the current POC cycle. An entry without
        // an explicit high part matches by low bits only (section 8.3.2).
        for (i, entry) in long_term.iter().enumerate() {
            if short_term
                .iter()
                .any(|short| entry.matches(poc, seq.poc_bits, short.delta))
                || long_term[..i].iter().any(|other| entry.conflicts(*other))
            {
                return Err(Error::Value("duplicate reference picture"));
            }
        }
        Ok(Self {
            short_term_index,
            short_term,
            long_term,
            predicted,
        })
    }

    /// Number of distinct entries used by this picture (`NumPicTotalCurr`).
    #[must_use]
    pub fn used(&self) -> usize {
        self.short_term.iter().filter(|r| r.used).count()
            + self.long_term.iter().filter(|r| r.used).count()
    }
}

impl LongReference {
    /// Syntax value in `PocLtCurr` or `PocLtFoll` (8-5). With no cycle
    /// signalled, this is just the low part, even after a wrap.
    pub(crate) fn order(self, poc: i32, width: u8) -> i64 {
        let low = i64::from(self.poc_lsb);
        self.cycles.map_or(low, |cycles| {
            low + ((i64::from(poc >> width) - i64::from(cycles)) << width)
        })
    }

    /// Within a list both entries constrain the comparison. Across lists
    /// only the following entry (`LtFoll`) is checked against the current
    /// one (`LtCurr`). Its explicit cycle cannot be compared to an implicit
    /// current cycle until the picture order count is known (8.3.2).
    fn conflicts(self, other: Self) -> bool {
        if self.poc_lsb != other.poc_lsb {
            return false;
        }
        match (self.cycles, other.cycles) {
            (Some(a), Some(b)) => a == b,
            (Some(_), None) => self.used || !other.used,
            (None, Some(_)) => other.used || !self.used,
            (None, None) => true,
        }
    }

    fn matches(self, poc: u16, width: u8, delta: i32) -> bool {
        let relative = i64::from(poc) + i64::from(delta);
        if let Some(cycles) = self.cycles {
            relative == i64::from(self.poc_lsb) - (i64::from(cycles) << width)
        } else {
            relative & ((1_i64 << width) - 1) == i64::from(self.poc_lsb)
        }
    }

    fn read(
        bits: &mut Bits<'_>,
        choices: &[LongTerm],
        width: u8,
        remaining: usize,
    ) -> Result<Vec<Self>, Error> {
        let available =
            u32::try_from(choices.len()).map_err(|_| Error::Limit("long-term candidates"))?;
        let slots = u32::try_from(remaining).map_err(|_| Error::Limit("reference pictures"))?;
        let from_sps = if choices.is_empty() {
            0
        } else {
            bits.limited(available.min(slots), "num_long_term_sps")?
        };
        let explicit = bits.limited(slots - from_sps, "num_long_term_pics")?;
        let mut entries = Vec::with_capacity((from_sps + explicit) as usize);
        let mut cycle = 0;
        for i in 0..from_sps + explicit {
            let (index, poc_lsb, used) = if i < from_sps {
                let index = bits.choice(choices.len(), "lt_idx_sps")?;
                let selected = choices[usize::from(index)];
                (Some(index), selected.poc_lsb, selected.used)
            } else {
                (None, bits.word(u32::from(width))?, bits.flag()?)
            };

            // The two groups accumulate independently. An absent cycle
            // contributes zero even though this entry matches by LSB only.
            if i == from_sps {
                cycle = 0;
            }
            let cycles = if bits.flag()? {
                cycle += bits.limited(1 << (32 - width), "delta_poc_msb_cycle_lt")?;
                Some(cycle)
            } else {
                None
            };
            entries.push(Self {
                index,
                poc_lsb,
                used,
                cycles,
            });
        }
        Ok(entries)
    }
}
