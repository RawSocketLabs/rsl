//! A block of another file on its way to a new one.

use alloc::vec::Vec;
use core::ops::Range;

use crate::WriteError;
use crate::block::Block;
use crate::ebml::{Id, Vint};
use crate::encode::Elements;
use crate::pieces::Mix;

/// How a block will be stored. Its frames and most elements beside it are copied from the source.
pub(crate) struct Moved {
    /// The new track number.
    number: Vint,

    /// The block's flags, lacing and frames.
    rest: Range<u64>,

    /// What comes after the block, if it is in a `BlockGroup`.
    group: Option<Group>,

    /// Length of the whole element.
    pub(crate) len: u64,
}

/// What a `BlockGroup` has after its Block.
struct Group {
    /// The duration and padding.
    known: Elements,

    /// Everything else, as it is in the source.
    other: Vec<Range<u64>>,
}

impl Moved {
    /// Checks that `block` can be stored as it is, with `number` as that of its track.
    pub(crate) fn new(block: &Block, number: u64) -> Result<Self, WriteError> {
        // Durations and references inside it are kept, and they count its own track's ticks.
        if block.pts.is_none() {
            return Err(WriteError::ScaledTrack);
        }
        if block.other.iter().any(|other| other.id == Id::CODEC_STATE) {
            return Err(WriteError::CodecState);
        }
        let id = block.element.id;
        let not_this = WriteError::NotThis(id);
        let holder = block.element.range();
        let inside = |range: Range<u64>| {
            let fits =
                holder.start <= range.start && range.start <= range.end && range.end <= holder.end;
            fits.then_some(range).ok_or(not_this.clone())
        };
        let mut moved = Self {
            number: Vint::shortest(number),
            rest: inside(block.stored.clone())?,
            group: None,
            len: 0,
        };
        let contents = if id == Id::SIMPLE_BLOCK {
            moved.block_len()
        } else {
            let scale = u64::from(block.scale);
            let padding = 0_i64
                .checked_sub_unsigned(block.discard.start)
                .and_then(|padding| padding.checked_add_unsigned(block.discard.end));
            let mut known = Elements::new();
            if let Some(duration) = block.duration {
                known.uint(Id::BLOCK_DURATION, duration / scale);
            }
            match padding.ok_or(not_this.clone())? {
                0 => {}
                padding => known.int(Id::DISCARD_PADDING, padding),
            }
            let other = block.other.iter();
            let other = other.filter(|other| !matches!(other.id, Id::CRC_32 | Id::VOID));
            let other = other.map(|other| inside(other.range()));
            let group = Group {
                known,
                other: other.collect::<Result<_, _>>()?,
            };
            let block = Elements::len_of(Id::BLOCK, moved.block_len());
            let contents = block + group.len();
            moved.group = Some(group);
            contents
        };
        moved.len = Elements::len_of(id, contents);
        Ok(moved)
    }

    /// Length of the contents of its Block or `SimpleBlock`.
    const fn block_len(&self) -> u64 {
        self.number.width as u64 + 2 + (self.rest.end - self.rest.start)
    }

    /// Writes it with `time` as its place in the Cluster.
    pub(crate) fn write(&self, time: i16, out: &mut Mix) {
        let len = self.block_len();
        let id = if let Some(group) = &self.group {
            let block = Elements::len_of(Id::BLOCK, len);
            out.new.head(Id::BLOCK_GROUP, block + group.len());
            Id::BLOCK
        } else {
            Id::SIMPLE_BLOCK
        };
        out.new.head(id, len);
        out.new.vint(self.number);
        out.new.raw(&time.to_be_bytes());
        out.source(&self.rest);
        if let Some(group) = &self.group {
            out.new.raw(group.known.as_slice());
            for other in &group.other {
                out.source(other);
            }
        }
    }
}

impl Group {
    fn len(&self) -> u64 {
        let other = self.other.iter().map(|other| other.end - other.start);
        self.known.len() as u64 + other.sum::<u64>()
    }
}
