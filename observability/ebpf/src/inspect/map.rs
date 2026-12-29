//! What Linux tells about one map, beyond its layout.

use std::io;
use std::num::NonZeroU32;
use std::os::fd::AsFd;

use super::program::Namespace;
use crate::loader::MapData;
use crate::sys::{self, Buffer, info};

/// What Linux tells about one map. The kind, the sizes and the name are in
/// [`MapData::spec`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct MapInfo {
    /// ID while the map exists.
    pub id: u32,

    /// The interface whose hardware holds the map.
    pub interface: Option<NonZeroU32>,

    /// The network namespace of that interface.
    pub namespace: Option<Namespace>,

    /// ID of its type information, for [`types`](super::types).
    pub types: Option<NonZeroU32>,

    /// Type ID of the key, zero if unknown.
    pub key_type: u32,

    /// Type ID of the value, zero if unknown.
    pub value_type: u32,

    /// For the map of a `struct_ops` structure, the type ID of its value in the
    /// type information [`kernel_types`](Self::kernel_types).
    pub kernel_value_type: Option<NonZeroU32>,

    /// ID of the kernel's own type information, or of the module that has the
    /// structure, for a `struct_ops` structure.
    pub kernel_types: Option<NonZeroU32>,

    /// Number whose meaning depends on the kind of map, such as the hash
    /// functions of a Bloom filter or the address of an arena.
    pub extra: u64,
}

fn describe(buf: &Buffer<{ info::MAP_INFO }>) -> MapInfo {
    let raw = info::map_info(buf);
    MapInfo {
        id: raw.id,
        interface: raw.interface,
        namespace: raw.namespace.map(Namespace::from_raw),
        kernel_value_type: raw.kernel_value_type,
        types: raw.types,
        key_type: raw.key_type,
        value_type: raw.value_type,
        kernel_types: raw.kernel_types,
        extra: raw.extra,
    }
}

impl MapData {
    /// What Linux tells about this map, beyond its [layout](Self::spec).
    ///
    /// # Errors
    ///
    /// Returns kernel or short-information errors.
    pub fn info(&self) -> io::Result<MapInfo> {
        Ok(describe(&sys::info(self.as_fd(), 80)?.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_is_described_from_its_fields() {
        let mut info = Buffer([0; info::MAP_INFO]);
        for at in [4, 40, 44, 64, 68, 72, 76] {
            info.put(at, u32::try_from(at).unwrap());
        }
        info.put64(48, 5);
        info.put64(56, 6);
        info.put64(80, 1 << 40);
        let id = NonZeroU32::new;
        let seen = describe(&info);
        assert_eq!((seen.id, seen.interface), (4, id(40)));
        assert_eq!(
            (seen.kernel_value_type, seen.kernel_types),
            (id(44), id(76))
        );
        assert_eq!(
            (seen.types, seen.key_type, seen.value_type),
            (id(64), 68, 72)
        );
        let namespace = Namespace {
            device: 5,
            inode: 6,
        };
        assert_eq!((seen.namespace, seen.extra), (Some(namespace), 1 << 40));
    }
}
