//! Which frames a frame depends on.

use crate::bits::Bits;
use crate::headers::Slots;
use crate::{Error, Sequence};

/// Which of a frame's references is which, as the standard names them.
const LAST: usize = 0;
const GOLDEN: usize = 3;
const BWDREF: usize = 4;
const ALTREF2: usize = 5;
const ALTREF: usize = 6;

/// A frame that blocks can be predicted from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reference {
    /// Which of the 8 slots has it (`ref_frame_idx`).
    pub slot: u8,

    /// Its place in the order of showing (`OrderHints`).
    pub order_hint: u8,

    /// Whether it is shown later than the frame that uses it (`RefFrameSignBias`).
    pub is_later: bool,
}

/// The places of the frames in the slots, as a frame sees them that is shown at `now`.
struct Places {
    /// How much later each one is shown.
    distances: [i16; 8],

    /// Which ones have been taken.
    is_used: [bool; 8],
}

impl Reference {
    /// Reads all of them for a frame shown at `now`.
    pub(crate) fn read_all(
        bits: &mut Bits<'_>,
        sequence: &Sequence,
        slots: &Slots,
        now: u8,
    ) -> Result<[Self; 7], Error> {
        let mut chosen = None;
        if sequence.order_hint_bits > 0 && bits.flag()? {
            let last = bits.byte(3)?;
            let golden = bits.byte(3)?;
            chosen = Some(Places::new(sequence, slots, now)?.choose(last, golden)?);
        }
        let mut references = [Self {
            slot: 0,
            order_hint: 0,
            is_later: false,
        }; 7];
        for (at, reference) in references.iter_mut().enumerate() {
            let slot = match chosen {
                Some(chosen) => chosen[at],
                None => bits.byte(3)?,
            };
            // The number that the frame there should have is not needed to decode anything.
            if let Some(ids) = sequence.ids {
                bits.take(ids.difference_bits.into())?;
            }
            let order_hint = slots.order_hint(slot)?;
            let is_later = sequence.distance(order_hint, now) > 0;
            *reference = Self {
                slot,
                order_hint,
                is_later,
            };
        }
        Ok(references)
    }
}

impl Places {
    fn new(sequence: &Sequence, slots: &Slots, now: u8) -> Result<Self, Error> {
        let mut distances = [0; 8];
        for (slot, distance) in (0..).zip(&mut distances) {
            *distance = sequence.distance(slots.order_hint(slot)?, now);
        }
        Ok(Self {
            distances,
            is_used: [false; 8],
        })
    }

    /// Finds all references if a frame only names two of them (`set_frame_refs`, section 7.8).
    fn choose(mut self, last: u8, golden: u8) -> Result<[u8; 7], Error> {
        for (slot, name) in [(last, "last_frame_idx"), (golden, "gold_frame_idx")] {
            if self.distances[usize::from(slot)] >= 0 {
                return Err(Error::Value(name));
            }
            self.is_used[usize::from(slot)] = true;
        }
        let mut chosen = [None; 7];
        chosen[LAST] = Some(last);
        chosen[GOLDEN] = Some(golden);
        chosen[ALTREF] = self.latest(true);
        chosen[BWDREF] = self.earliest_later();
        chosen[ALTREF2] = self.earliest_later();
        for reference in &mut chosen {
            if reference.is_none() {
                *reference = self.latest(false);
            }
        }

        // What is left all gets the frame that is shown first, even if it is used already.
        let first = (0..)
            .zip(self.distances)
            .min_by_key(|&(_, distance)| distance);
        let first = first.map_or(0, |(slot, _)| slot);
        Ok(chosen.map(|slot| slot.unwrap_or(first)))
    }

    /// Takes the frame shown last of those shown later than now, or of those shown earlier.
    fn latest(&mut self, is_later: bool) -> Option<u8> {
        let slot = self
            .unused()
            .filter(|&(_, distance)| (distance >= 0) == is_later)
            .max_by_key(|&(_, distance)| distance);
        self.take(slot)
    }

    /// Takes the frame shown first of those shown later than now.
    fn earliest_later(&mut self) -> Option<u8> {
        let slot = self
            .unused()
            .filter(|&(_, distance)| distance >= 0)
            .min_by_key(|&(_, distance)| distance);
        self.take(slot)
    }

    /// The slots that have not been taken, and how much later their frames are shown.
    fn unused(&self) -> impl Iterator<Item = (u8, i16)> {
        let all = (0..).zip(self.distances).zip(self.is_used);
        all.filter(|&(_, is_used)| !is_used).map(|(slot, _)| slot)
    }

    fn take(&mut self, slot: Option<(u8, i16)>) -> Option<u8> {
        let (slot, _) = slot?;
        self.is_used[usize::from(slot)] = true;
        Some(slot)
    }
}
