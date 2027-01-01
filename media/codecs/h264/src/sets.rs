//! The parameter sets that a stream has had so far.

use alloc::borrow::ToOwned;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::bits::Bits;
use crate::{Error, Feature, Kind, PictureSet, SequenceSet, Slice, Unit};

/// The parameter sets that a stream has had so far, which are needed to read a slice.
#[derive(Clone, Debug, Default)]
pub struct Sets {
    /// By their numbers.
    sequences: BTreeMap<u8, Arc<SequenceSet>>,

    /// By their numbers.
    pictures: BTreeMap<u8, Stored>,
}

/// A picture parameter set, which can't be read before the sequence that it goes with is known. That may come later, or
/// change.
#[derive(Clone, Debug)]
struct Stored {
    /// The number of that sequence.
    sequence: u8,

    /// What the unit had after its first byte.
    payload: Vec<u8>,

    /// What that is, or what is wrong with it, once it has been read.
    read: Option<Result<Arc<PictureSet>, Error>>,
}

impl Stored {
    /// Parse once for the current sequence, whether requested by a slice
    /// or by a caller that must export the entire configuration.
    fn resolve<'a>(
        &'a mut self,
        sequences: &'a BTreeMap<u8, Arc<SequenceSet>>,
    ) -> Result<(&'a Arc<SequenceSet>, &'a Arc<PictureSet>), Error> {
        let sequence = sequences
            .get(&self.sequence)
            .ok_or(Error::NoSequence(self.sequence))?;
        let picture = self
            .read
            .get_or_insert_with(|| PictureSet::read(&self.payload, sequence).map(Arc::new));
        Ok((sequence, picture.as_ref().map_err(|e| *e)?))
    }
}

impl Sets {
    /// Bytes that a picture parameter set may have. Its lists take less than half of that.
    const MOST: usize = 4096;

    /// Without any.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            sequences: BTreeMap::new(),
            pictures: BTreeMap::new(),
        }
    }

    /// Keeps a parameter set, instead of an earlier one that had its number. Other kinds of unit change nothing.
    ///
    /// # Errors
    ///
    /// If it can't be read. The earlier one is gone then as well, since the slices that follow are not meant for it:
    /// they are refused until another one comes. Only if not even the number can be read, all are kept.
    ///
    /// Of a picture parameter set, only the numbers are read here, so whatever else is wrong with it comes up with each
    /// slice that needs it. Use [`Self::check_pictures`] to check even unused ones.
    pub fn add(&mut self, unit: &Unit<'_>) -> Result<(), Error> {
        match unit.kind {
            Kind::SequenceSet => self.add_sequence(&unit.payload()),
            Kind::PictureSet => self.add_picture(&unit.payload()),
            _ => Ok(()),
        }
    }

    fn add_sequence(&mut self, payload: &[u8]) -> Result<(), Error> {
        let set = match SequenceSet::read(payload) {
            Ok(set) => set,
            Err(error) => {
                if let Ok(id) = SequenceSet::id(payload) {
                    self.sequences.remove(&id);
                }
                return Err(error);
            }
        };
        let id = set.id;
        // Many streams repeat it, and what goes with it stays valid then.
        if self.sequences.get(&id).is_some_and(|old| **old == set) {
            return Ok(());
        }
        for picture in self.pictures.values_mut() {
            if picture.sequence == id {
                picture.read = None;
            }
        }
        self.sequences.insert(id, Arc::new(set));
        Ok(())
    }

    fn add_picture(&mut self, payload: &[u8]) -> Result<(), Error> {
        let (id, sequence) = PictureSet::ids(payload)?;
        if payload.len() > Self::MOST {
            self.pictures.remove(&id);
            // One with slice groups can say for each macroblock which of them it is in.
            PictureSet::check_groups(payload)?;
            return Err(Error::Long(payload.len()));
        }
        if self
            .pictures
            .get(&id)
            .is_some_and(|old| old.payload == payload)
        {
            return Ok(());
        }
        let stored = Stored {
            sequence,
            payload: payload.to_owned(),
            read: None,
        };
        self.pictures.insert(id, stored);
        Ok(())
    }

    /// The sequence parameter sets, in the order of their numbers.
    pub fn sequences(&self) -> impl Iterator<Item = &SequenceSet> {
        self.sequences.values().map(AsRef::as_ref)
    }

    /// Inspect picture sets in ID order, including those unused by slices.
    /// Each item resolves one set against its current sequence on demand.
    /// Errors are local to the item, so a missing sequence or an invalid
    /// picture set does not prevent inspecting later sets.
    pub fn pictures(&mut self) -> impl ExactSizeIterator<Item = Result<&PictureSet, Error>> {
        let sequences = &self.sequences;
        self.pictures.values_mut().map(move |stored| {
            stored
                .resolve(sequences)
                .map(|(_, picture)| picture.as_ref())
        })
    }

    /// Read every stored picture parameter set against its current sequence
    /// and return the number of distinct picture set IDs. Call after loading
    /// a complete configuration when even sets unused by slices will be sent
    /// to another decoder. [`Self::add`] still permits a picture set to arrive
    /// before its sequence and replaces earlier sets with the same ID.
    ///
    /// # Errors
    /// The first missing sequence or invalid picture set, in picture ID order.
    pub fn check_pictures(&mut self) -> Result<usize, Error> {
        for picture in self.pictures() {
            picture?;
        }
        Ok(self.pictures.len())
    }

    /// Reads what a slice says before its macroblocks.
    ///
    /// # Errors
    ///
    /// If its parameter sets are missing or broken, or it is broken itself, or the unit has no slice.
    pub fn slice(&mut self, unit: &Unit<'_>) -> Result<Slice, Error> {
        let (slice, _) = self.open(unit, &unit.payload())?;
        Ok(slice)
    }

    /// Reads what a slice says before its macroblocks, and gives the bits that follow. `payload` is that of the unit.
    pub(crate) fn open<'a>(
        &mut self,
        unit: &Unit<'_>,
        payload: &'a [u8],
    ) -> Result<(Slice, Bits<'a>), Error> {
        match unit.kind {
            Kind::Slice | Kind::IdrSlice => {}
            Kind::Partition => return Err(Error::Unsupported(Feature::Partitions)),
            _ => return Err(Error::Value("nal_unit_type of a slice")),
        }
        let id = Slice::picture_id(payload)?;
        let stored = self.pictures.get_mut(&id).ok_or(Error::NoPicture(id))?;
        let (sequence, picture) = stored.resolve(&self.sequences)?;
        Slice::read(unit, payload, sequence, picture)
    }
}
