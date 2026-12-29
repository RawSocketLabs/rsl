//! Compare an object's map contract with a candidate for reuse.
//!
//! Matching layout alone says nothing about the meaning of stored values.
//! Check application schema or object identity separately.

use core::fmt;

/// Existence requirement for a single hash or array update.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u64)]
pub enum Update {
    /// Insert or replace.
    #[default]
    Any = 0,

    /// Insert only. An array always has an entry at every valid index.
    Insert = 1,

    /// Replace only.
    Replace = 2,
}

/// The part of a map's layout exposed by both ELF declarations and Linux.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout {
    /// Raw Linux map type, including types the loader does not wrap.
    pub kind: u32,

    /// Bytes in a key.
    pub key_size: u32,

    /// Bytes in one value (per CPU for per-CPU maps).
    pub value_size: u32,

    /// Entries or, for a ring, bytes.
    pub max_entries: u32,

    /// Linux map creation flags.
    pub flags: u32,
}

/// Creation flag of a ring that overwrites its oldest records
/// (`BPF_F_RB_OVERWRITE`).
pub(crate) const RING_OVERWRITE: u32 = 1 << 19;

/// The first `bits` bits of an address, the key of a prefix map.
///
/// ```
/// use rsl_ebpf::maps::Prefix;
///
/// let home = Prefix::new(16, [192, 168, 0, 0]);
/// assert_eq!(home.bits(), 16);
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct Prefix<const N: usize> {
    /// Length in bits. Linux aligns the key by itself, and an array of bytes
    /// leaves no padding for any `N`.
    bits: [u8; 4],

    /// The address, first byte first.
    address: [u8; N],
}

// SAFETY: Both fields are arrays of bytes, so nothing is padded and any bytes
// are valid. The attribute fixes their order.
unsafe impl<const N: usize> crate::Plain for Prefix<N> {}

impl<const N: usize> Prefix<N> {
    /// Name a prefix, or a complete address to look up with all its bits.
    /// Linux refuses a length beyond the address and ignores the bits of the
    /// address behind the prefix.
    #[inline]
    #[must_use]
    pub const fn new(bits: u32, address: [u8; N]) -> Self {
        Self {
            bits: bits.to_ne_bytes(),
            address,
        }
    }

    /// A complete address, to look up the longest prefix that matches it.
    #[allow(clippy::cast_possible_truncation)]
    #[inline]
    #[must_use]
    pub const fn address(address: [u8; N]) -> Self {
        Self::new(N as u32 * 8, address)
    }

    /// Length in bits.
    #[inline]
    #[must_use]
    pub const fn bits(&self) -> u32 {
        u32::from_ne_bytes(self.bits)
    }

    /// The bytes of the address.
    #[inline]
    #[must_use]
    pub const fn bytes(&self) -> [u8; N] {
        self.address
    }
}

/// The words of a map that a producer declares in its `maps` section.
///
/// A plain declaration is the five words of [`Layout`], as other loaders know
/// it. Some kinds need more. Their longer form has a mark where the older form
/// has an ID that is always zero, so another loader refuses it.
pub(crate) mod record {
    /// Bytes of a plain declaration.
    #[cfg(feature = "elf")]
    pub(crate) const PLAIN: usize = 20;

    /// Bytes of the longer form. A map of maps has the declaration of its
    /// inner maps behind it.
    #[cfg(feature = "elf")]
    pub(crate) const EXTENDED: usize = 36;

    /// Word with the mark. The next two are the parameter of the kind, low
    /// half first, and the last one says how to describe key and value.
    #[cfg(feature = "elf")]
    pub(crate) const MARK_WORD: usize = 5;

    /// Marks the longer form, version one.
    pub(crate) const MARK: u32 = 0x4c53_5201;

    /// Describe the key as an `int` and the value as bytes. Zero stands for
    /// no description.
    pub(crate) const BYTES: u32 = 1;
}

/// How to check the capacity of a map retained across reloads.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Capacity {
    /// Require the same capacity as the declaration.
    #[default]
    Exact,

    /// Retain a previously chosen capacity. All other fields must match.
    Existing,
}

/// The first incompatible property, in validation order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Mismatch {
    /// A different kernel map name, compared as bytes.
    Name,

    /// A different map type.
    Kind,

    /// A different key width.
    KeySize,

    /// A different value width.
    ValueSize,

    /// Different creation flags.
    Flags,

    /// A different capacity.
    Capacity,

    /// Timers, locks or work at other places in the values.
    Fields,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let field = match self {
            Self::Name => "name",
            Self::Kind => "type",
            Self::KeySize => "key size",
            Self::ValueSize => "value size",
            Self::Flags => "flags",
            Self::Capacity => "capacity",
            Self::Fields => "fields that belong to Linux",
        };
        write!(f, "incompatible map {field}")
    }
}

impl core::error::Error for Mismatch {}

/// A declaration or runtime map. Use the expected kernel name, accounting
/// for the kernel's name length limit explicitly when necessary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Spec<'a> {
    /// Kernel map name, excluding the terminating NUL.
    pub name: &'a [u8],

    /// Physical map layout.
    pub layout: Layout,
}

impl Spec<'_> {
    /// Check a candidate without mutating it or acquiring a live handle.
    ///
    /// # Errors
    ///
    /// Returns [`Mismatch::Name`] for a different kernel name, otherwise the first layout
    /// mismatch.
    pub fn check(&self, actual: Spec<'_>, capacity: Capacity) -> Result<(), Mismatch> {
        if self.name != actual.name {
            return Err(Mismatch::Name);
        }
        self.layout.check(actual.layout, capacity)
    }
}

impl Layout {
    /// Validate a descriptor whose identity was established separately.
    ///
    /// # Errors
    ///
    /// Returns the first incompatible field, including the entry count when
    /// [`Capacity::Exact`] is requested.
    pub fn check(self, actual: Self, capacity: Capacity) -> Result<(), Mismatch> {
        let (a, b) = (self, actual);
        if a.kind != b.kind {
            Err(Mismatch::Kind)
        } else if a.key_size != b.key_size {
            Err(Mismatch::KeySize)
        } else if a.value_size != b.value_size {
            Err(Mismatch::ValueSize)
        } else if a.flags != b.flags {
            Err(Mismatch::Flags)
        } else if capacity == Capacity::Exact && a.max_entries != b.max_entries {
            Err(Mismatch::Capacity)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retaining_capacity_relaxes_only_capacity() {
        let layout = Layout {
            kind: 1,
            key_size: 4,
            value_size: 8,
            flags: 1,
            max_entries: 32,
        };
        let spec = Spec {
            name: b"jobs",
            layout,
        };
        let resized = Spec {
            layout: Layout {
                max_entries: 64,
                ..layout
            },
            ..spec
        };
        assert_eq!(spec.check(spec, Capacity::Exact), Ok(()));
        assert_eq!(
            spec.check(resized, Capacity::Exact),
            Err(Mismatch::Capacity)
        );
        assert_eq!(spec.check(resized, Capacity::Existing), Ok(()));
        for policy in [Capacity::Exact, Capacity::Existing] {
            assert_eq!(
                spec.check(
                    Spec {
                        name: b"job\xff",
                        ..spec
                    },
                    policy
                ),
                Err(Mismatch::Name)
            );
            for (bad, why) in [
                (Layout { kind: 2, ..layout }, Mismatch::Kind),
                (
                    Layout {
                        key_size: 8,
                        ..layout
                    },
                    Mismatch::KeySize,
                ),
                (
                    Layout {
                        value_size: 4,
                        ..layout
                    },
                    Mismatch::ValueSize,
                ),
                (Layout { flags: 0, ..layout }, Mismatch::Flags),
            ] {
                assert_eq!(
                    spec.check(
                        Spec {
                            layout: bad,
                            ..spec
                        },
                        policy
                    ),
                    Err(why)
                );
            }
        }
    }
}
