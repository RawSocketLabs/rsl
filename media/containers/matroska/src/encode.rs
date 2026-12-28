//! Elements on their way out.

use alloc::vec::Vec;

use crate::ebml::{Field, Vint};
use crate::{Error, Id};

/// Elements written one after the other.
#[derive(Clone, Debug, Default)]
pub(crate) struct Elements(Vec<u8>);

impl Elements {
    pub(crate) const fn new() -> Self {
        Self(Vec::new())
    }

    /// The children of `parent` as they are, without filler, a checksum that would no longer hold,
    /// and those that `dropped` picks.
    pub(crate) fn kept(parent: &Field<'_>, dropped: impl Fn(Id) -> bool) -> Result<Self, Error> {
        let mut kept = Self::new();
        for child in parent.children() {
            let child = child?;
            let id = child.id();
            if !dropped(id) && !matches!(id, Id::CRC_32 | Id::VOID) {
                kept.raw(parent.stored(&child));
            }
        }
        Ok(kept)
    }

    /// A `SeekHead` that lists elements by ID and Segment Position.
    pub(crate) fn seek_head(listed: impl Iterator<Item = (Id, u64)>) -> Self {
        let mut list = Self::new();
        for (id, position) in listed {
            let mut seek = Self::new();
            seek.binary(Id::SEEK_ID, &id.get().to_be_bytes());
            seek.uint(Id::SEEK_POSITION, position);
            list.binary(Id::SEEK, seek.as_slice());
        }
        let mut seek_head = Self::new();
        seek_head.binary(Id::SEEK_HEAD, list.as_slice());
        seek_head
    }

    /// Bytes that an element with contents of `len` bytes takes.
    pub(crate) fn len_of(id: Id, len: u64) -> u64 {
        let id = 4 - u64::from(id.get().leading_zeros() / 8);
        id + Vint::shortest(len).width as u64 + len
    }

    pub(crate) const fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    /// The ID and size of an element whose contents, `len` bytes, are written next.
    pub(crate) fn head(&mut self, id: Id, len: u64) {
        self.id(id);
        self.vint(Vint::shortest(len));
    }

    /// The ID of an element whose size, left open for now, always takes [`Vint::MAX`] bytes.
    pub(crate) fn open_head(&mut self, id: Id) {
        self.id(id);
        self.vint(Vint::OPEN);
    }

    pub(crate) fn vint(&mut self, vint: Vint) {
        self.raw(&vint.raw().to_be_bytes()[Vint::MAX - vint.width..]);
    }

    fn id(&mut self, id: Id) {
        let bytes = id.get().to_be_bytes();
        let unused = id.get().leading_zeros() as usize / 8;
        self.raw(&bytes[unused..]);
    }

    /// Bytes that belong to an element whose head is written, or are whole elements themselves.
    pub(crate) fn raw(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    pub(crate) fn binary(&mut self, id: Id, contents: &[u8]) {
        self.head(id, contents.len() as u64);
        self.raw(contents);
    }

    /// An unsigned integer in as few bytes as hold it, and at least one, because an empty element
    /// can mean its default instead.
    pub(crate) fn uint(&mut self, id: Id, value: u64) {
        let bytes = value.to_be_bytes();
        let unused = value.leading_zeros() as usize / 8;
        self.binary(id, &bytes[unused.min(7)..]);
    }

    /// A signed integer in as few bytes as hold it, and at least one.
    pub(crate) fn int(&mut self, id: Id, value: i64) {
        let bytes = value.to_be_bytes();
        // The first bit that is kept has to be the sign.
        let magnitude = if value < 0 { !value } else { value };
        let unused = (magnitude.leading_zeros() as usize - 1) / 8;
        self.binary(id, &bytes[unused.min(7)..]);
    }

    pub(crate) fn float(&mut self, id: Id, value: f64) {
        self.binary(id, &value.to_be_bytes());
    }

    /// Filler that takes `len` bytes altogether, which must be at least 2.
    pub(crate) fn void(&mut self, len: usize) {
        self.id(Id::VOID);
        let short = len - 2;
        let size = if short < 0x7F {
            Vint::shortest(short as u64)
        } else {
            Vint {
                value: (len - 1 - Vint::MAX) as u64,
                width: Vint::MAX,
            }
        };
        self.vint(size);
        self.0.resize(self.0.len() + len - 1 - size.width, 0);
    }

    /// Puts `size` where [`open_head`](Self::open_head) left the size open, `at` bytes in.
    pub(crate) fn close(&mut self, at: usize, size: u64) {
        self.0[at..at + Vint::MAX].copy_from_slice(&Self::size_bytes(size));
    }

    /// A size as it goes where one was left open.
    pub(crate) fn size_bytes(size: u64) -> [u8; Vint::MAX] {
        let size = Vint {
            value: size,
            width: Vint::MAX,
        };
        size.raw().to_be_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All ones means an open size, so the last value of each width takes one byte more.
    #[test]
    fn sizes_take_as_few_bytes_as_they_can() {
        for (len, expected) in [
            (0, &[0xEC, 0x80][..]),
            (126, &[0xEC, 0xFE]),
            (127, &[0xEC, 0x40, 0x7F]),
            (16_382, &[0xEC, 0x7F, 0xFE]),
            (16_383, &[0xEC, 0x20, 0x3F, 0xFF]),
        ] {
            let mut out = Elements::new();
            out.head(Id::VOID, len);
            assert_eq!(out.as_slice(), expected, "{len}");
        }
    }

    #[test]
    fn filler_takes_exactly_the_room_it_is_given() {
        for len in 2..300 {
            let mut out = Elements::new();
            out.void(len);
            assert_eq!(out.len(), len);
            let head = crate::ebml::Head::read(out.as_slice())
                .ok()
                .expect("a head");
            assert_eq!(head.size, Some((len - head.width) as u64), "{len}");
        }
    }

    #[test]
    fn integers_take_at_least_one_byte() {
        let written = |value| {
            let mut out = Elements::new();
            out.uint(Id::TIMESTAMP, value);
            out.into_bytes()
        };
        assert_eq!(written(0), [0xE7, 0x81, 0]);
        assert_eq!(written(0xFF), [0xE7, 0x81, 0xFF]);
        assert_eq!(written(0x100), [0xE7, 0x82, 1, 0]);
        assert_eq!(written(u64::MAX).len(), 10);
    }

    #[test]
    fn signed_integers_keep_their_sign() {
        for (value, expected) in [
            (0, &[0xE7, 0x81, 0][..]),
            (-1, &[0xE7, 0x81, 0xFF]),
            (127, &[0xE7, 0x81, 0x7F]),
            (128, &[0xE7, 0x82, 0, 0x80]),
            (-128, &[0xE7, 0x81, 0x80]),
            (-129, &[0xE7, 0x82, 0xFF, 0x7F]),
            (i64::MIN, &[0xE7, 0x88, 0x80, 0, 0, 0, 0, 0, 0, 0]),
        ] {
            let mut out = Elements::new();
            out.int(Id::TIMESTAMP, value);
            assert_eq!(out.as_slice(), expected, "{value}");
        }
    }
}
