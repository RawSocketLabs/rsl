//! Slice segment boundaries, entry point offsets and header extensions.

use alloc::borrow::Cow;
use alloc::vec::Vec;

use crate::bits::Bits;
use crate::unit::escape;
use crate::{Error, Kind, Resolved, Sets, Slice, Unit};

/// Start of one independently entropy-coded subset in a slice segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct EntryPoint {
    /// Byte position in [`Unit::bytes`], counting the two-byte NAL header
    /// and any emulation prevention bytes.
    pub stored: usize,

    /// Byte position in [`Segment::payload`], excluding the NAL header
    /// and all emulation prevention bytes.
    pub unescaped: usize,
}

/// One coded slice segment with its parameter sets and entropy-coded data.
/// A dependent segment shares the preceding independent segment's slice
/// fields, but has its own address, entry points and extension.
#[derive(Debug)]
#[non_exhaustive]
pub struct Segment<'sets, 'data> {
    /// Active parameter sets selected by the slice header.
    pub sets: Resolved<'sets>,

    /// Whether this is the first segment of a picture.
    pub first: bool,

    /// Whether earlier pictures should be discarded at random access.
    pub no_output_of_prior_pics: bool,

    /// First coding tree block in picture raster order.
    pub address: u32,

    /// Independent slice fields. Absent for a dependent segment.
    pub slice: Option<Slice>,

    /// Uninterpreted slice segment header extension bytes, if signalled.
    pub extension: Option<Vec<u8>>,

    /// Unescaped payload, including trailing bits and CABAC zero words.
    payload: Cow<'data, [u8]>,

    /// One point per subset, including the first.
    entries: Vec<EntryPoint>,
}

impl Sets {
    /// Reads a base-layer slice segment header, resolves its parameter sets
    /// and locates the entropy-coded subsets. Does not decode block data
    /// or enforce ordering and inheritance across segments of a picture.
    /// Supports up to 131,072 subsets per segment.
    ///
    /// # Errors
    ///
    /// If the unit is not a supported slice, parameter sets are missing or
    /// inconsistent, a header is malformed, or an entry point is out of bounds.
    pub fn slice<'s, 'd>(&'s self, unit: &Unit<'d>) -> Result<Segment<'s, 'd>, Error> {
        self.slice_limited(unit, u64::MAX)
    }

    pub(crate) fn slice_limited<'s, 'd>(
        &'s self,
        unit: &Unit<'d>,
        most: u64,
    ) -> Result<Segment<'s, 'd>, Error> {
        let Kind::Slice(number) = unit.kind else {
            return Err(Error::Value("nal_unit_type"));
        };
        if unit.layer != 0 {
            return Err(Error::Layer(unit.layer));
        }
        let payload = unit.payload_limited(most)?;
        let left = most
            .checked_sub(owned_bytes(&payload))
            .ok_or(Error::Limit("slice payload storage"))?;
        let bits = &mut Bits::segment(&payload)?;
        let first = bits.flag()?;
        let no_output_of_prior_pics = number >= 16 && bits.flag()?;
        let picture_id = bits.small(63, "slice_pic_parameter_set_id")?;
        let sets = self.resolve(picture_id)?;
        if unit.temporal < sets.picture.temporal
            || usize::from(unit.temporal) >= sets.sequence.ordering.len()
            || (unit.temporal > 0
                && sets.sequence.temporal_nesting
                && !matches!(number, 2 | 3 | 6..=9))
        {
            return Err(Error::Value("TemporalId"));
        }
        let extensions = sets.sequence.other_extensions | sets.picture.other_extensions;
        if extensions & 0x70 != 0 {
            return Err(Error::Extension(if extensions & 0x40 != 0 {
                "multilayer"
            } else if extensions & 0x20 != 0 {
                "3D"
            } else {
                "screen content"
            }));
        }
        let dependent = !first && sets.picture.dependent_segments && bits.flag()?;
        let address = if first {
            0
        } else {
            let at = bits.index(sets.grid.ctbs(), "slice_segment_address")?;
            if at == 0 {
                return Err(Error::Value("slice_segment_address"));
            }
            at
        };
        let slice = (!dependent)
            .then(|| Slice::read(bits, &sets, number, unit.temporal))
            .transpose()?;
        let mut entries = EntryPoint::offsets(bits, &sets, address, left)?;
        let extension = if sets.picture.header_extension {
            let length = bits.limited(256, "slice_segment_header_extension_length")?;
            let data = (0..length)
                .map(|_| bits.byte(8))
                .collect::<Result<_, _>>()?;
            Some(data)
        } else {
            None
        };
        let start = bits.align()?;
        let end = start + bits.remaining().div_ceil(8);
        EntryPoint::locate(&mut entries, &unit.bytes[2..], payload.len(), start, end)?;
        Ok(Segment {
            sets,
            first,
            no_output_of_prior_pics,
            address,
            slice,
            extension,
            payload,
            entries,
        })
    }
}

#[expect(
    clippy::ptr_arg,
    reason = "measure the backing allocation only when owned"
)]
fn owned_bytes(payload: &Cow<'_, [u8]>) -> u64 {
    match payload {
        Cow::Owned(bytes) => bytes.capacity() as u64,
        Cow::Borrowed(_) => 0,
    }
}

impl Segment<'_, '_> {
    /// Input-sized allocations on top of the bounded header fields.
    pub(crate) fn bytes(&self) -> u64 {
        owned_bytes(&self.payload) + self.entries.capacity() as u64 * size_of::<EntryPoint>() as u64
    }

    /// Raw byte sequence payload, from the first header flag to the last
    /// CABAC zero word. The first two NAL header bytes are excluded.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Byte positions of the entropy-coded subsets in decoding order,
    /// including the first one immediately after header alignment.
    #[must_use]
    pub fn entries(&self) -> &[EntryPoint] {
        &self.entries
    }

    /// The unescaped data of each subset. The last one includes any
    /// trailing bits and CABAC zero words.
    pub fn subsets(&self) -> impl ExactSizeIterator<Item = &[u8]> {
        self.entries.iter().enumerate().map(|(i, entry)| {
            let end = self
                .entries
                .get(i + 1)
                .map_or(self.payload.len(), |next| next.unescaped);
            &self.payload[entry.unescaped..end]
        })
    }
}

impl EntryPoint {
    /// Initially the stored positions are relative to the first subset.
    fn offsets(
        bits: &mut Bits<'_>,
        sets: &Resolved<'_>,
        address: u32,
        most: u64,
    ) -> Result<Vec<Self>, Error> {
        let grid = &sets.grid;
        let sync = sets.picture.entropy_sync;
        let count = if sync || sets.picture.tiles.is_some() {
            let offsets = bits.ue()?;
            if !grid.permits_offsets(address, sync, offsets) {
                return Err(Error::Value("num_entry_point_offsets"));
            }
            offsets
        } else {
            0
        };
        if count >= 1 << 17 {
            return Err(Error::Limit("slice entry points"));
        }
        let width = if count == 0 {
            0
        } else {
            1 + bits.limited(31, "offset_len_minus1")?
        };
        if (width * count) as usize > bits.remaining() {
            return Err(Error::Short);
        }
        if (u64::from(count) + 1) * size_of::<Self>() as u64 > most {
            return Err(Error::Limit("slice entry point storage"));
        }
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(count as usize + 1)
            .map_err(|_| Error::Allocation)?;
        entries.push(Self {
            stored: 0,
            unescaped: 0,
        });
        let mut at = 0_usize;
        for _ in 0..count {
            at = at
                .checked_add(bits.take(width)? as usize)
                .and_then(|n| n.checked_add(1))
                .ok_or(Error::Value("entry_point_offset_minus1"))?;
            entries.push(Self {
                stored: at,
                unescaped: 0,
            });
        }
        Ok(entries)
    }

    /// Header length is measured without escape bytes. Offset lengths,
    /// in contrast, count all bytes in the stored segment (7.4.7.1).
    /// Visit the escape positions once in increasing order.
    fn locate(
        entries: &mut [Self],
        stored: &[u8],
        raw_len: usize,
        start: usize,
        end: usize,
    ) -> Result<(), Error> {
        let mut next = if stored.len() == raw_len {
            None
        } else {
            escape(stored)?
        };
        let mut removed = 0;
        let mut base = start;
        for (i, entry) in entries.iter_mut().enumerate() {
            while let Some(at) = next {
                if at >= base && at - base >= entry.stored {
                    break;
                }
                removed += 1;
                if i == 0 {
                    base += 1;
                }
                let rest = at + 1;
                next = escape(&stored[rest..])?.map(|n| rest + n);
            }
            if entry.stored >= stored.len() - base {
                return Err(Error::Value("entry_point_offset_minus1"));
            }
            let pos = base + entry.stored;
            let raw = pos - removed;
            if raw >= end || next == Some(pos) {
                return Err(Error::Value("entry_point_offset_minus1"));
            }
            entry.stored = pos + 2;
            entry.unescaped = raw;
        }
        Ok(())
    }
}
