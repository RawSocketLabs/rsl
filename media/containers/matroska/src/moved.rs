//! A block on its way to a new file.

use alloc::vec::Vec;
use core::ops::Range;

use media_types::{Discard, Packet, Payload};

use crate::WriteError;
use crate::block::Block;
use crate::ebml::{Id, Vint};
use crate::encode::Elements;
use crate::layout::Layout;
use crate::pieces::Mix;

/// How a block will be stored. Its frames are copied from the source, and so are most elements beside it if it
/// was a block there.
pub(crate) struct Moved {
    /// The new track number.
    number: Vint,

    /// The block's flags, if they are new.
    flags: Option<u8>,

    /// The block's frames, after its flags and lacing if they come from the source.
    rest: Payload,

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
        let stored = inside(block.stored.clone())?;
        let rest = Payload::contiguous(stored.start, stored.end - stored.start);
        let rest = rest.expect("it is inside the element");
        let group = if id == Id::SIMPLE_BLOCK {
            None
        } else {
            let duration = block.duration.map(|ns| ns / u64::from(block.scale));
            let known = Group::known(duration, block.discard)?;
            let other = block.other.iter();
            let other = other.filter(|other| !matches!(other.id, Id::CRC_32 | Id::VOID));
            let other = other.map(|other| inside(other.range()));
            Some(Group {
                known,
                other: other.collect::<Result<_, _>>()?,
            })
        };
        Ok(Self::sized(number, None, rest, group))
    }

    /// A frame that was not in a block before, in a file whose ticks last `scale` nanoseconds. `duration` is
    /// stored, not the packet's own.
    pub(crate) fn made(
        packet: &Packet,
        duration: Option<u64>,
        number: u64,
        scale: u32,
    ) -> Result<Self, WriteError> {
        /// The flag of a `SimpleBlock` that can be decoded without another.
        const KEY: u8 = 0x80;

        if packet.setup != 0 {
            return Err(WriteError::Setups);
        }
        if packet.payload.stored_len() > Layout::MAX_FILE {
            return Err(WriteError::TooLarge(Id::BLOCK));
        }
        let scale = u64::from(scale);
        let duration = match duration {
            Some(ns) if ns % scale != 0 => return Err(WriteError::BetweenTicks),
            duration => duration.map(|ns| ns / scale),
        };
        let mut known = Group::known(duration, packet.discard)?;
        let is_simple = known.len() == 0;
        if !is_simple && !packet.key {
            // Only this says that it needs others, and 0 that it is not known which (RFC 9559 section 10.4).
            known.int(Id::REFERENCE_BLOCK, 0);
        }
        let flags = if is_simple && packet.key { KEY } else { 0 };
        let group = (!is_simple).then_some(Group {
            known,
            other: Vec::new(),
        });
        let frame = packet.payload.clone();
        Ok(Self::sized(number, Some(flags), frame, group))
    }

    fn sized(number: u64, flags: Option<u8>, rest: Payload, group: Option<Group>) -> Self {
        let mut moved = Self {
            number: Vint::shortest(number),
            flags,
            rest,
            group,
            len: 0,
        };
        let block = moved.block_len();
        moved.len = if let Some(group) = &moved.group {
            let block = Elements::len_of(Id::BLOCK, block);
            Elements::len_of(Id::BLOCK_GROUP, block + group.len())
        } else {
            Elements::len_of(Id::SIMPLE_BLOCK, block)
        };
        moved
    }

    /// The element that holds it.
    pub(crate) const fn id(&self) -> Id {
        if self.group.is_some() {
            Id::BLOCK_GROUP
        } else {
            Id::SIMPLE_BLOCK
        }
    }

    /// Length of the contents of its Block or `SimpleBlock`.
    fn block_len(&self) -> u64 {
        let flags = u64::from(self.flags.is_some());
        self.number.width as u64 + 2 + flags + self.rest.stored_len()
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
        if let Some(flags) = self.flags {
            out.new.raw(&[flags]);
        }
        for piece in self.rest.ranges() {
            out.source(&piece);
        }
        if let Some(group) = &self.group {
            out.new.raw(group.known.as_slice());
            for other in &group.other {
                out.source(other);
            }
        }
    }
}

impl Group {
    /// The elements for a duration in ticks and for padding, if there are any.
    fn known(duration: Option<u64>, discard: Discard) -> Result<Elements, WriteError> {
        let mut known = Elements::new();
        if let Some(duration) = duration {
            known.uint(Id::BLOCK_DURATION, duration);
        }
        // Its sign says which end it is at.
        let padding = match discard {
            Discard { start: 0, end } => i64::try_from(end).ok(),
            Discard { start, end: 0 } => 0_i64.checked_sub_unsigned(start),
            _ => None,
        };
        match padding.ok_or(WriteError::Discard)? {
            0 => {}
            padding => known.int(Id::DISCARD_PADDING, padding),
        }
        Ok(known)
    }

    fn len(&self) -> u64 {
        let other = self.other.iter().map(|other| other.end - other.start);
        self.known.len() as u64 + other.sum::<u64>()
    }
}
