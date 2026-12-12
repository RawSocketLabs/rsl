//! Collections framed by the byte length of their complete encoding.

use alloc::vec::Vec;
use core::any::Any;
use core::marker::PhantomData;

use super::{
    BitDecode, BitEncode, BitError, BitWriter, CountPrefix, ErrorKind, Layout, Sink, Source,
    nested_vec, prefix_for_count, sealed,
};
use crate::{BitOrder, Bits, ByteOrder};

/// Read a byte length of type `P`, then decode exactly that many bytes of elements.
///
/// # Errors
/// Propagates prefix and [region](read_list_body) errors.
#[inline]
pub fn read_list<S: Source, P: CountPrefix, T: BitDecode>(r: &mut S) -> Result<Vec<T>, BitError> {
    let len = r.read::<P>()?.to_count();
    read_list_body(r, len)
}

/// Decode a list after its byte length has already been read, without preallocating from it.
///
/// # Errors
/// Reports an overrun, a short input, excessive nesting, or an element that fails
/// to move the cursor forward. A partial last element cannot borrow the next field.
#[inline]
pub fn read_list_body<S: Source, T: BitDecode>(r: &mut S, len: usize) -> Result<Vec<T>, BitError> {
    r.__bnb_read_list_body(len)
}

/// A nested list reborrows the parent cursor with narrower limits. This keeps
/// the concrete reader type stable even for a recursive element type.
#[inline]
pub(super) fn decode_region<S: Source, T: BitDecode>(
    mut region: super::LimitedSource<'_, S>,
) -> Result<Vec<T>, BitError> {
    let len = region.remaining_bits() / 8;
    nested_vec(&mut region, len, |region| {
        // Keep the scalar path for a partial last element so it fails at
        // the same position with the same shortfall as an ordinary read.
        let width = T::__BNB_DECODE_BYTES;
        if width != 0 && len % width == 0 {
            return T::decode_vec(region, len / width);
        }
        let mut items = Vec::new();
        while region.bit_pos() < region.end_bit() {
            let before = region.bit_pos();
            let item = T::bit_decode(region)?;
            if region.bit_pos() <= before {
                return Err(BitError::new(ErrorKind::NoProgress, before));
            }
            items.push(item);
        }
        Ok(items)
    })
}

/// Write a checked byte length of type `P` and the encoded elements.
///
/// Unsigned integer runs write directly after checking the length. Other
/// bodies are buffered once, with the destination's layout, absolute bit
/// position and shared scratch state. Scratch changes are retained on error.
///
/// # Errors
/// Each element must make progress, and the complete body must occupy a whole
/// number of bytes representable by `P`. Propagates element and sink errors.
pub fn write_list<K: Sink, P: CountPrefix, T: BitEncode>(
    items: &[T],
    w: &mut K,
) -> Result<(), BitError> {
    let at = w.bit_pos();
    let start = at
        .checked_add(P::BITS as usize)
        .ok_or_else(|| BitError::new(ErrorKind::PositionOverflow, at))?;
    if start % 8 != 0 {
        return Err(BitError::new(ErrorKind::NotByteAligned, start));
    }

    // Only integer runs have a known, position-independent byte width and
    // no fallible element conversion. Check both limits before the prefix.
    let width = T::__BNB_ENCODE_BYTES;
    if let Some(limit) = ((usize::MAX - start) / 8).checked_div(width) {
        if items.len() > limit {
            return Err(BitError::new(ErrorKind::PositionOverflow, at));
        }
        w.write(prefix_for_count::<P>(items.len() * width, at)?)?;
        return T::encode_slice(items, w);
    }
    let mut body = ListWriter::<P> {
        bytes: BitWriter::with_layout(Layout {
            bit: w.bit_order(),
            byte: w.byte_order(),
        }),
        scratch: w.scratch(),
        start,
        prefix: PhantomData,
    };

    // Estimate one byte per caller-provided item. Cap the hint for large
    // slices of zero-sized elements and narrow prefixes.
    let hint = items.len().min(4096);
    if P::try_from_count(hint).is_ok() {
        body.bytes.bytes.reserve(hint);
    }
    for item in items {
        let before = body.bit_pos();
        item.bit_encode(&mut body)?;
        if body.bit_pos() == before {
            return Err(BitError::new(ErrorKind::NoProgress, before));
        }
    }
    if body.bytes.bit_len() % 8 != 0 {
        return Err(BitError::new(ErrorKind::NotByteAligned, body.bit_pos()));
    }
    let bytes = body.bytes.into_bytes();
    w.write(prefix_for_count::<P>(bytes.len(), at)?)?;
    w.write_bytes(&bytes)
}

/// Body staging for a single list. Check capacity before extending the buffer.
struct ListWriter<'a, P> {
    /// Packed bytes in the caller's layout.
    bytes: BitWriter,

    /// Scratch shared with preceding and following fields.
    scratch: Option<&'a mut dyn Any>,

    /// Bit offset immediately after the eventual prefix.
    start: usize,

    /// The wire type limits the number of bytes this buffer can hold.
    prefix: PhantomData<P>,
}

impl<P: CountPrefix> ListWriter<'_, P> {
    /// Bound both absolute position and allocation before accepting a write.
    #[inline]
    fn check(&self, bits: usize) -> Result<(), BitError> {
        let max_bytes = 1usize.checked_shl(P::BITS).map_or(usize::MAX, |n| n - 1);
        let limit = max_bytes.saturating_mul(8).min(usize::MAX - self.start);
        if limit
            .checked_sub(bits)
            .is_some_and(|last| self.bytes.bit_len() <= last)
        {
            return Ok(());
        }
        self.over_limit(bits)
    }

    /// Distinguish position overflow from a length the prefix cannot encode.
    #[cold]
    fn over_limit(&self, bits: usize) -> Result<(), BitError> {
        let end = self
            .bit_pos()
            .checked_add(bits)
            .ok_or_else(|| BitError::new(ErrorKind::PositionOverflow, self.bit_pos()))?;
        prefix_for_count::<P>(
            (end - self.start).div_ceil(8),
            self.start - P::BITS as usize,
        )?;
        Ok(())
    }
}

impl<P> sealed::Sealed for ListWriter<'_, P> {}

impl<P: CountPrefix> Sink for ListWriter<'_, P> {
    fn bit_pos(&self) -> usize {
        self.start + self.bytes.bit_len()
    }

    fn byte_order(&self) -> ByteOrder {
        self.bytes.byte_order()
    }

    fn bit_order(&self) -> BitOrder {
        self.bytes.bit_order()
    }

    fn scratch(&mut self) -> Option<&mut dyn Any> {
        self.scratch.as_deref_mut()
    }

    #[inline]
    fn write<T: Bits>(&mut self, value: T) -> Result<(), BitError> {
        self.check(T::BITS as usize)?;
        self.bytes.write(value)
    }

    fn write_bits(&mut self, value: u128, n: u32) -> Result<(), BitError> {
        if n > 128 {
            return Err(BitError::new(
                ErrorKind::TooWide { width: n as usize },
                self.bit_pos(),
            ));
        }
        self.check(n as usize)?;
        self.bytes.write_bits(value, n)
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), BitError> {
        self.check(bytes.len().saturating_mul(8))?;
        self.bytes.write_bytes(bytes)
    }
}
