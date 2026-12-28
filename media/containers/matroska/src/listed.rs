//! What the first `SeekHead` of a new file lists, and what may go beside it.

use alloc::vec::Vec;

use crate::WriteError;
use crate::ebml::{Element, Id};
use crate::encode::Elements;

/// The elements a file starts with and their Segment Positions.
#[derive(Clone, Debug, Default)]
pub(crate) struct Listed(Vec<(Id, u64)>);

impl Listed {
    /// Bytes kept for the first `SeekHead`, and for programs that add to the file later.
    pub(crate) const LEN: usize = 1024;

    /// Longest entry in a `SeekHead`.
    const ENTRY: usize = 21;

    /// Most entries that fit, whose head is 6 bytes, leaving 2 for the smallest filler. The index and the
    /// second `SeekHead` need one each.
    const MAX: usize = (Self::LEN - 8) / Self::ENTRY - 2;

    /// Whether there is no room for another passed on.
    pub(crate) const fn is_full(&self) -> bool {
        self.0.len() == Self::MAX
    }

    pub(crate) fn add(&mut self, id: Id, position: u64) {
        self.0.push((id, position));
    }

    /// Checks that a file with these may also have an `id` of another file.
    pub(crate) fn check(&self, id: Id) -> Result<(), WriteError> {
        // Everything that sits in a Segment has an ID of four bytes (RFC 9559 section 6.1).
        let on_top = id.get().leading_zeros() < 8;
        let ours = matches!(
            id,
            Id::EBML | Id::SEGMENT | Id::SEEK_HEAD | Id::INFO | Id::TRACKS | Id::CLUSTER | Id::CUES
        );
        if ours || !on_top {
            return Err(WriteError::Misplaced(id));
        }
        let only_one = matches!(id, Id::CHAPTERS | Id::ATTACHMENTS);
        if only_one && self.0.iter().any(|(listed, _)| *listed == id) {
            return Err(WriteError::Duplicate(id));
        }
        Ok(())
    }

    /// The `SeekHead`, and filler for the rest of its room.
    pub(crate) fn seek_head(&self) -> Elements {
        let mut list = Elements::seek_head(self.0.iter().copied());
        list.void(Self::LEN - list.len());
        list
    }
}

impl Element {
    /// How many bytes it takes, if it ends after it starts.
    pub(crate) fn checked_len(&self) -> Result<u64, WriteError> {
        let len = self.body.end.checked_sub(self.at);
        len.ok_or(WriteError::TooLarge(self.id))
    }
}
