//! Picture order constraints that outlive the decoded picture buffer.

use alloc::collections::BTreeMap;

use crate::{Error, Kind, Resolved};

/// Information about one coded video sequence, including hidden pictures.
#[derive(Default)]
pub(super) struct History {
    /// The active VPS and SPS, invalidated by a replacement with different content.
    active: Option<(u8, u8)>,

    /// Disjoint inclusive runs of coded picture order counts (8.3.1).
    runs: BTreeMap<i32, i32>,

    /// Greatest count marked for output, including pictures still waiting.
    greatest_output: Option<i32>,

    /// Greatest count of any IRAP, even if hidden.
    greatest_irap: Option<i32>,

    /// Output pictures before the current IRAP also precede its RADL pictures.
    before_radl: Option<i32>,

    /// Earlier IRAP pictures precede the RASL pictures of the current CRA.
    before_rasl: Option<i32>,

    /// Smallest RADL count at this access point.
    first_radl: Option<i32>,

    /// Must be smaller than every RADL count, regardless of decoding order.
    last_rasl: Option<i32>,

    /// Previous eligible picture and its RPS, including generated pictures.
    /// A generated count need not fit the domain of coded picture counts.
    previous: [i64; 16],

    /// Bits signalled in slice headers of this sequence.
    mask: i64,

    /// The prefix of `previous` that is populated.
    count: usize,

    /// A second picture in the previous POC set has the same low bits.
    collisions: u16,
}

impl History {
    /// The first run is fixed bookkeeping. A contiguous stream uses only
    /// that run once its B pictures arrive. Charge sparse streams per entry,
    /// allowing space for the tree's internal nodes and unused capacity.
    pub(super) fn bytes(&self) -> u64 {
        self.runs.len().saturating_sub(1) as u64 * 64
    }

    /// A new CVS may activate new sets. Between pictures of the same CVS
    /// even a temporary replacement of either active set is forbidden.
    pub(super) fn changed(&mut self, kind: Kind, id: u8) {
        if let Some((video, sequence)) = self.active
            && ((kind == Kind::VideoSet && video == id)
                || (kind == Kind::SequenceSet && sequence == id))
        {
            self.active = None;
        }
    }

    pub(super) fn activate(&mut self, sets: &Resolved<'_>, reset: bool) -> Result<(), Error> {
        let ids = (sets.video.id, sets.sequence.id);
        if reset {
            *self = Self {
                active: Some(ids),
                ..Self::default()
            };
        } else if self.active != Some(ids) {
            return Err(Error::Value("active sequence parameter sets"));
        }
        Ok(())
    }

    /// Check both directions because leading pictures may arrive in
    /// either order. The bounds are in output order (7.4.2.2).
    pub(super) fn record(
        &mut self,
        number: u8,
        poc: i32,
        output: bool,
        free: u64,
    ) -> Result<(), Error> {
        self.insert(poc, free)?;
        match number {
            16..=21 => {
                if self.greatest_output >= Some(poc) {
                    return Err(Error::Value("random access picture order"));
                }
                self.before_radl = self.greatest_output;
                self.before_rasl = self.greatest_irap;
                self.greatest_irap = self.greatest_irap.max(Some(poc));
                self.first_radl = None;
                self.last_rasl = None;
            }
            6 | 7 => {
                if self.before_radl.max(self.last_rasl) >= Some(poc) {
                    return Err(Error::Value("RADL picture order"));
                }
                self.first_radl = Some(self.first_radl.map_or(poc, |old| old.min(poc)));
            }
            8 | 9 => {
                if self.before_rasl >= Some(poc)
                    || self.first_radl.is_some_and(|first| poc >= first)
                {
                    return Err(Error::Value("RASL picture order"));
                }
                self.last_rasl = self.last_rasl.max(Some(poc));
            }
            _ => {}
        }
        if output {
            self.greatest_output = self.greatest_output.max(Some(poc));
        }
        Ok(())
    }

    fn insert(&mut self, poc: i32, free: u64) -> Result<(), Error> {
        let left = self.runs.range(..=poc).next_back();
        if left.is_some_and(|(_, end)| *end >= poc) {
            return Err(Error::Value("picture order count"));
        }
        let earlier = left
            .filter(|(_, end)| end.checked_add(1) == Some(poc))
            .map(|(&start, _)| start);
        let next = poc
            .checked_add(1)
            .and_then(|start| self.runs.remove(&start));
        if let Some(start) = earlier {
            self.runs.insert(start, next.unwrap_or(poc));
        } else {
            if next.is_none() && !self.runs.is_empty() && free < 64 {
                return Err(Error::Limit("picture order history"));
            }
            self.runs.insert(poc, next.unwrap_or(poc));
        }
        Ok(())
    }

    /// Section 7.4.7.1 counts the previous eligible temporal-zero
    /// picture, its RPS and all intervening pictures. The latter are all
    /// derived relative to the same POC in one interval exactly one cycle
    /// wide. Their low bits are therefore distinct from one another.
    pub(super) fn remember(
        &mut self,
        poc: i32,
        width: u8,
        eligible: bool,
        references: impl Iterator<Item = i64>,
    ) {
        let poc = i64::from(poc);
        if eligible {
            self.count = 0;
            self.collisions = 0;
            self.mask = (1 << width) - 1;
            for value in core::iter::once(poc).chain(references) {
                self.note_collision(value);
                self.previous[self.count] = value;
                self.count += 1;
            }
        } else {
            self.note_collision(poc);
        }
    }

    fn note_collision(&mut self, value: i64) {
        let different_cycle = |&v: &i64| v != value && (v ^ value) & self.mask == 0;
        if let Some(at) = self.previous[..self.count].iter().position(different_cycle) {
            self.collisions |= 1 << at;
        }
    }

    pub(super) fn ambiguous(&self, value: u16) -> bool {
        self.collisions != 0
            && self.previous[..self.count]
                .iter()
                .enumerate()
                .any(|(i, &v)| v & self.mask == i64::from(value) && self.collisions & (1 << i) != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparsity_is_bounded_and_filling_the_gaps_returns_storage() {
        let mut history = History::default();
        history.record(19, 0, true, 0).unwrap();
        history.record(1, 2, false, 64).unwrap();
        assert_eq!(history.bytes(), 64);
        assert_eq!(
            history.record(1, 4, false, 63),
            Err(Error::Limit("picture order history"))
        );
        history.record(1, 1, false, 0).unwrap();
        assert_eq!(history.bytes(), 0);
        history.record(1, 3, true, 0).unwrap();
        assert_eq!(
            history.record(1, 1, true, 0),
            Err(Error::Value("picture order count"))
        );
        for count in [i32::MAX, i32::MIN, i32::MAX - 1, i32::MIN + 1] {
            history.insert(count, 64).unwrap();
            assert!(history.insert(count, 64).is_err());
        }
        assert_eq!(history.bytes(), 128);
    }

    #[test]
    fn repeating_a_generated_count_does_not_make_two_values() {
        let mut history = History::default();
        history.remember(0, 4, true, [-1, -2].into_iter());
        history.remember(-1, 4, false, core::iter::empty());
        assert!(!history.ambiguous(15));
    }

    #[test]
    fn low_bit_collisions_survive_retirement_until_the_next_eligible_picture() {
        let mut history = History::default();
        history.remember(16, 4, true, [0, 5].into_iter());
        history.remember(17, 4, false, core::iter::empty());
        assert!(history.ambiguous(0));
        assert!(!history.ambiguous(5));
        history.remember(21, 4, false, core::iter::empty());
        assert!(history.ambiguous(5));
        history.remember(22, 4, true, [16, 21].into_iter());
        assert!(!history.ambiguous(0));
        assert!(!history.ambiguous(5));
    }
}
