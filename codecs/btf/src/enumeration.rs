use core::fmt;

use super::{Btf, Definition, Error, unique, valid_query};

/// An enum definition, either `BTF_KIND_ENUM` or `BTF_KIND_ENUM64`.
#[derive(Clone, Copy)]
pub struct Enumeration<'a>(Definition<'a>);

impl fmt::Debug for Enumeration<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Enumeration")
            .field("id", &self.id())
            .field("size_bytes", &self.size_bytes())
            .field("is_signed", &self.is_signed())
            .finish()
    }
}

/// A constant with the signedness encoded by the enum's kind flag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EnumValue {
    /// Sign-extended from the record's 32- or 64-bit value.
    Signed(i64),

    /// Zero-extended from the record's 32- or 64-bit value.
    Unsigned(u64),
}

impl Btf<'_> {
    /// All enums in ID order, including anonymous definitions.
    pub fn enums(&self) -> impl Iterator<Item = Enumeration<'_>> {
        self.definitions()
            .filter(|d| matches!(d.record.kind(), 6 | 19))
            .map(Enumeration)
    }

    /// Resolve a named definition across both enum encodings.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] or [`Error::Ambiguous`] unless exactly one enum matches.
    pub fn unique_enum(&self, name: &str) -> Result<Enumeration<'_>, Error> {
        if !valid_query(name) {
            return Err(Error::Missing);
        }
        unique(
            self.enums()
                .filter(|e| self.matches(e.0.record.name_offset(), name)),
        )
    }
}

impl<'a> Enumeration<'a> {
    /// Local one-based type ID.
    #[must_use]
    pub fn id(self) -> u32 {
        self.0.id
    }

    /// Exact name bytes, empty for an anonymous enum.
    #[must_use]
    pub fn name(self) -> &'a [u8] {
        self.0.btf.name(self.0.record.name_offset())
    }

    /// Declared size of an instance, independent of the constant encoding.
    #[must_use]
    pub fn size_bytes(self) -> u32 {
        self.0.record.size_or_type()
    }

    /// Whether the kind flag declares signed constants.
    #[must_use]
    pub fn is_signed(self) -> bool {
        self.0.record.flag()
    }

    fn entries(self) -> impl ExactSizeIterator<Item = &'a [u8]> {
        let stride = if self.0.record.kind() == 19 { 12 } else { 8 };
        self.0.record.entries(stride).chunks_exact(stride)
    }

    fn decode(self, entry: &[u8]) -> EnumValue {
        let order = self.0.btf.order;
        let low = order.word(&entry[4..]);
        if entry.len() == 8 && self.is_signed() {
            return EnumValue::Signed(i64::from(i32::from_ne_bytes(low.to_ne_bytes())));
        }
        // ENUM64 stores the low word first in both byte orders.
        let mut bits = u64::from(low);
        if entry.len() == 12 {
            bits |= u64::from(order.word(&entry[8..])) << 32;
        }
        if self.is_signed() {
            EnumValue::Signed(i64::from_ne_bytes(bits.to_ne_bytes()))
        } else {
            EnumValue::Unsigned(bits)
        }
    }

    /// Enumerator names and values in declaration order.
    pub fn values(self) -> impl ExactSizeIterator<Item = (&'a [u8], EnumValue)> {
        let btf = self.0.btf;
        self.entries()
            .map(move |entry| (btf.name(btf.order.word(entry)), self.decode(entry)))
    }

    /// Look up a single enumerator without losing signedness.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] or [`Error::Ambiguous`] unless exactly one name matches.
    pub fn value(self, name: &str) -> Result<EnumValue, Error> {
        if !valid_query(name) {
            return Err(Error::Missing);
        }
        let btf = self.0.btf;
        let entry = unique(
            self.entries()
                .filter(|e| btf.matches(btf.order.word(e), name)),
        )?;
        Ok(self.decode(entry))
    }
}
