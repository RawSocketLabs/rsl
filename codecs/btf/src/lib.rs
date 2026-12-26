//! Borrowed type layouts from standalone Linux BTF v1 sections.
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
//! Named lookups require a nonempty, exact name. A layout alone says nothing
//! about whether a particular memory access is valid.

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod aggregate;
mod enumeration;
mod error;
mod parse;

use alloc::vec::Vec;
use core::fmt;

pub use aggregate::{Aggregate, Member};
pub use enumeration::{EnumValue, Enumeration};
pub use error::Error;
use parse::Order;

/// Validated record boundaries, indexed by local ID, over borrowed type and string data.
pub struct Btf<'data> {
    /// Raw type section.
    types: &'data [u8],

    /// NUL-terminated string section.
    strings: &'data [u8],

    /// Section byte order.
    order: Order,

    /// Byte offset of ID i + 1 in slot i. ID zero is void.
    offsets: Vec<u32>,
}

impl fmt::Debug for Btf<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Btf")
            .field("type_count", &self.type_count())
            .finish_non_exhaustive()
    }
}

impl Btf<'_> {
    /// Number of non-void records, including kinds without a public view.
    #[must_use]
    pub fn type_count(&self) -> usize {
        self.offsets.len()
    }

    fn record(&self, id: u32) -> Record<'_> {
        self.at(self.offsets[id as usize - 1])
    }

    fn at(&self, offset: u32) -> Record<'_> {
        Record {
            bytes: &self.types[offset as usize..],
            order: self.order,
        }
    }

    fn definitions(&self) -> impl Iterator<Item = Definition<'_>> {
        (1..).zip(&self.offsets).map(|(id, &offset)| Definition {
            btf: self,
            id,
            record: self.at(offset),
        })
    }

    fn name(&self, offset: u32) -> &[u8] {
        let suffix = &self.strings[offset as usize..];
        let len = suffix
            .iter()
            .position(|&b| b == 0)
            .expect("terminated string section");
        &suffix[..len]
    }

    fn matches(&self, offset: u32, name: &str) -> bool {
        let suffix = &self.strings[offset as usize..];
        suffix.get(name.len()) == Some(&0) && suffix.starts_with(name.as_bytes())
    }
}

fn valid_query(name: &str) -> bool {
    !name.is_empty() && !name.as_bytes().contains(&0)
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
struct Definition<'a> {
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
