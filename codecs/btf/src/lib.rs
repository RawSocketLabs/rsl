//! Borrowed type layouts from Linux BTF v1 sections, standalone or split.
//!
//! ```
//! use btf::{Btf, Error};
//!
//! fn index_offset(bytes: &[u8]) -> Result<u32, Error> {
//!     let btf = Btf::parse(bytes)?;
//!     let tty = btf.unique_struct("tty_struct")?;
//!     tty.member("index")?.byte_offset()
//! }
//! ```
//!
//! Type IDs are local to one input. Resolve a definition once and keep its handle
//! to inspect more fields. Names borrow the original bytes without assuming UTF-8.
//! Named lookups require an exact, nonempty name without NUL bytes. A query
//! longer than 512 bytes exceeds the search budget. Enumeration preserves longer
//! names. A layout alone says nothing about whether a memory access is valid.

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod aggregate;
mod declarations;
mod enumeration;
mod error;
mod parse;
mod types;

use alloc::vec::Vec;
use core::fmt;
use core::num::NonZeroU32;

pub use aggregate::{Aggregate, Field, Integer, Member, Type};
pub use declarations::{DataSection, Parameter, Variable};
pub use enumeration::{EnumValue, Enumeration, Enumerator};
pub use error::Error;
use parse::Order;
pub use types::{IntegerEncoding, Kind, Prototype};

const MAX_ID: u32 = 0x000f_ffff;

/// Target pointer width, supplied by the caller because raw BTF omits it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PointerSize {
    /// Four bytes per pointer.
    Bits32,

    /// Eight bytes per pointer.
    Bits64,
}

/// Validated record boundaries, indexed by local ID, over borrowed type and string data.
pub struct Btf<'data> {
    /// Raw type section.
    types: &'data [u8],

    /// NUL-terminated string section.
    strings: &'data [u8],

    /// Section byte order.
    order: Order,

    /// Pointer extent to check in members and arrays on this target.
    pointer_size: Option<PointerSize>,

    /// Byte offset of ID i + 1 in slot i. ID zero is void.
    offsets: Vec<u32>,

    /// Sorted prefix keys and IDs for named structs and enums.
    names: Vec<u32>,

    /// The section whose IDs and strings this one continues, if split.
    base: Option<&'data Btf<'data>>,

    /// The kernel's number for the object these bytes came from.
    object_id: Option<NonZeroU32>,
}

impl fmt::Debug for Btf<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Btf")
            .field("type_count", &self.type_count())
            .finish_non_exhaustive()
    }
}

impl Btf<'_> {
    /// Check pointer extents against a known target ABI during subsequent
    /// lookups, including arrays and promoted members. The width is a caller
    /// assumption. This neither detects the ABI nor validates pointer values.
    #[must_use]
    pub fn with_pointer_size(mut self, size: PointerSize) -> Self {
        self.pointer_size = Some(size);
        self
    }

    /// The caller's target width, or `None` for the default one-byte lower bound.
    #[must_use]
    pub fn pointer_size(&self) -> Option<PointerSize> {
        self.pointer_size
    }

    fn pointer_bytes(&self) -> Option<u32> {
        match self.pointer_size {
            Some(PointerSize::Bits32) => Some(4),
            Some(PointerSize::Bits64) => Some(8),
            None => None,
        }
    }

    /// Remember which loaded kernel object these bytes describe, as numbered
    /// by `BPF_OBJ_GET_INFO_BY_FD`. The reader stores it for loaders of BPF
    /// programs, which need it next to a type ID of a kernel module.
    #[must_use]
    pub fn with_object_id(mut self, id: NonZeroU32) -> Self {
        self.object_id = Some(id);
        self
    }

    /// The number given to [`Self::with_object_id`].
    #[must_use]
    pub fn object_id(&self) -> Option<NonZeroU32> {
        self.object_id
    }

    /// The section that a split section continues.
    #[must_use]
    pub fn base(&self) -> Option<&Btf<'_>> {
        self.base
    }

    /// Highest type ID of the base, zero for a standalone section.
    fn first(&self) -> u32 {
        self.base.map_or(0, Self::last)
    }

    /// Highest type ID that a record of this section can refer to.
    fn last(&self) -> u32 {
        let own = u32::try_from(self.offsets.len()).expect("parsing limits the IDs to MAX_ID");
        self.first() + own
    }

    /// Number of non-void records of this section, including kinds without
    /// a public view. Records of a base do not count.
    #[must_use]
    pub fn type_count(&self) -> usize {
        self.offsets.len()
    }

    /// Heap capacity in bytes retained by the two indexes. Excludes the
    /// borrowed input, the reader itself and allocator overhead.
    #[must_use]
    pub fn index_bytes(&self) -> usize {
        (self.offsets.capacity() + self.names.capacity()) * size_of::<u32>()
    }

    #[inline]
    fn record(&self, id: u32) -> Record<'_> {
        match self.base {
            None => self.at(self.offsets[id as usize - 1]),
            Some(base) => self.split_record(base, id),
        }
    }

    #[cold]
    #[inline(never)]
    fn split_record<'a>(&'a self, base: &'a Btf<'a>, id: u32) -> Record<'a> {
        if id <= base.last() {
            base.record(id)
        } else {
            self.at(self.offsets[(id - base.last()) as usize - 1])
        }
    }

    /// Byte offset in the type table that holds this record.
    #[inline]
    fn position(&self, id: u32) -> u32 {
        match self.base {
            None => self.offsets[id as usize - 1],
            Some(base) if id <= base.last() => base.position(id),
            Some(base) => self.offsets[(id - base.last()) as usize - 1],
        }
    }

    /// Strings from this offset to the end of their table.
    #[inline]
    fn suffix(&self, offset: u32) -> Option<&[u8]> {
        let offset = offset as usize;
        match self.base {
            None => self.strings.get(offset..),
            Some(base) => self.split_suffix(base, offset),
        }
    }

    #[cold]
    #[inline(never)]
    fn split_suffix<'a>(&'a self, base: &'a Btf<'a>, offset: usize) -> Option<&'a [u8]> {
        if offset < base.strings.len() {
            base.strings.get(offset..)
        } else {
            self.strings.get(offset - base.strings.len()..)
        }
    }

    fn at(&self, offset: u32) -> Record<'_> {
        Record {
            bytes: &self.types[offset as usize..],
            order: self.order,
        }
    }

    /// Every non-void declaration in ID order, including unnamed definitions,
    /// aliases and qualifiers. This walks the existing directory without
    /// allocating or following type edges. A split section lists only its
    /// own definitions, and lookups by name find only those.
    pub fn definitions(&self) -> impl Iterator<Item = Definition<'_>> {
        (self.first() + 1..)
            .zip(&self.offsets)
            .map(|(id, &offset)| Definition {
                btf: self,
                id,
                record: self.at(offset),
            })
    }

    fn definition(&self, id: u32) -> Definition<'_> {
        Definition {
            btf: self,
            id,
            record: self.record(id),
        }
    }

    fn named<'a>(&'a self, name: &str) -> Result<impl Iterator<Item = Definition<'a>>, Error> {
        check_query(name)?;
        let key = prefix_key(name.as_bytes());
        let start = self.names.partition_point(|&entry| entry < key);
        Ok(self.names[start..]
            .iter()
            .take_while(move |&&entry| entry & !MAX_ID == key)
            .map(|&entry| self.definition(entry & MAX_ID))
            .filter(move |d| self.matches(d.record.name_offset(), name)))
    }

    fn name(&self, offset: u32) -> &[u8] {
        let suffix = self.suffix(offset).expect("checked name offset");
        let len = suffix
            .iter()
            .position(|&b| b == 0)
            .expect("terminated string section");
        &suffix[..len]
    }

    #[inline]
    fn matches(&self, offset: u32, name: &str) -> bool {
        self.suffix(offset).is_some_and(|suffix| {
            suffix.get(name.len()) == Some(&0) && suffix.starts_with(name.as_bytes())
        })
    }
}

// The low 20 bits hold the ID. Hash at most 16 bytes so even a million
// references into one long string take bounded work. Always compare the
// complete name on a hit. Sorting the packed words also preserves ID order.
fn prefix_key(bytes: &[u8]) -> u32 {
    let mut hash = 0_u32;
    for &byte in bytes.iter().take(16) {
        if byte == 0 {
            break;
        }
        hash = hash.wrapping_mul(31).wrapping_add(u32::from(byte));
    }
    hash << 20
}

// Bound the cost of each exact comparison, including many references to
// the same long string. Linux uses KSYM_NAME_LEN for BTF identifiers.
fn check_query(name: &str) -> Result<(), Error> {
    if name.len() > 512 {
        return Err(Error::LimitExceeded);
    }
    if name.is_empty() || name.as_bytes().contains(&0) {
        return Err(Error::Missing);
    }
    Ok(())
}

fn unique<T>(mut candidates: impl Iterator<Item = T>) -> Result<T, Error> {
    let first = candidates.next().ok_or(Error::Missing)?;
    if candidates.next().is_some() {
        return Err(Error::Ambiguous);
    }
    Ok(first)
}

/// A source-bound definition. An ID alone cannot identify a record across inputs.
#[derive(Clone, Copy)]
pub struct Definition<'a> {
    /// Reader that owns the ID directory and borrows both sections.
    btf: &'a Btf<'a>,

    /// Local ID, never zero.
    id: u32,

    /// The type record in this reader.
    record: Record<'a>,
}

/// View over a checked header and the bytes that follow it.
#[derive(Clone, Copy)]
struct Record<'a> {
    /// Type section from this record onward.
    bytes: &'a [u8],

    /// Byte order for every word of this record.
    order: Order,
}

impl<'a> Record<'a> {
    fn name_offset(self) -> u32 {
        self.order.word(self.bytes)
    }

    fn info(self) -> u32 {
        self.order.word(&self.bytes[4..])
    }

    fn size_or_type(self) -> u32 {
        self.order.word(&self.bytes[8..])
    }

    fn kind(self) -> u8 {
        ((self.info() >> 24) & 0x7f) as u8
    }

    fn count(self) -> u32 {
        self.info() & 0x00ff_ffff
    }

    fn flag(self) -> bool {
        self.info() >> 31 != 0
    }

    fn entries(self, stride: usize) -> &'a [u8] {
        &self.bytes[12..12 + self.count() as usize * stride]
    }

    fn position(self, member: &[u8]) -> (u32, u8) {
        let raw = self.order.word(&member[8..]);
        if self.flag() {
            (raw & 0x00ff_ffff, (raw >> 24) as u8)
        } else {
            (raw, 0)
        }
    }
}
