//! Compare an object's map contract with a candidate for reuse.
//!
//! Matching layout alone says nothing about the meaning of stored values.
//! Check application schema or object identity separately.

use core::fmt;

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

#[cfg(feature = "aya")]
impl From<&aya_obj::maps::Map> for Layout {
    fn from(map: &aya_obj::maps::Map) -> Self {
        Self {
            kind: map.map_type(),
            key_size: map.key_size(),
            value_size: map.value_size(),
            max_entries: map.max_entries(),
            flags: map.map_flags(),
        }
    }
}

#[cfg(feature = "aya")]
impl<'a> TryFrom<&'a aya::maps::MapInfo> for Spec<'a> {
    type Error = aya::maps::MapError;

    fn try_from(map: &'a aya::maps::MapInfo) -> Result<Self, Self::Error> {
        Ok(Self {
            name: map.name(),
            layout: Layout {
                kind: map.map_type()? as u32,
                key_size: map.key_size(),
                value_size: map.value_size(),
                max_entries: map.max_entries(),
                flags: map.map_flags(),
            },
        })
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
