//! Read stack-trace maps using the actual descriptor's value ABI.

use std::io;
use std::os::fd::AsFd;

use super::MapData;
use super::maps::mismatch;
use crate::maps::{Layout, Mismatch};
use crate::stack::{Format, Frames, Id};
use crate::sys::{self, invalid};
use crate::uapi::MapType;

/// Validated read layout for an address or build-ID stack map.
#[derive(Clone, Copy, Debug)]
struct Shape {
    /// A single frame's representation.
    format: Format,

    /// Number of bytes the kernel copies for one lookup.
    width: usize,

    /// The hash index range can be wider than the allocation count.
    buckets: u32,
}

impl Shape {
    fn check(layout: Layout) -> io::Result<Self> {
        let format = if layout.flags & Format::BuildIds.flags() == 0 {
            Format::Addresses
        } else {
            Format::BuildIds
        };
        let width = layout.value_size as usize;

        // Allow NUMA and read-only user access, reject write-only or
        // unknown modes. A successful conversion promises readable frames.
        let allowed = (1 << 2) | (1 << 3) | Format::BuildIds.flags();
        if layout.kind != MapType::StackTrace.number() {
            return Err(mismatch(Mismatch::Kind));
        }
        if layout.key_size != 4 {
            return Err(mismatch(Mismatch::KeySize));
        }
        if layout.flags & !allowed != 0 {
            return Err(mismatch(Mismatch::Flags));
        }
        if width == 0 || width % format.width() != 0 {
            return Err(mismatch(Mismatch::ValueSize));
        }
        if layout.max_entries == 0 || layout.max_entries > 1 << 31 {
            return Err(mismatch(Mismatch::Capacity));
        }
        Ok(Self {
            format,
            width,
            buckets: layout.max_entries.next_power_of_two(),
        })
    }

    fn key(self, id: Id) -> io::Result<[u8; 4]> {
        if id.get() >= self.buckets {
            return Err(invalid("stack ID outside the bucket table"));
        }
        Ok(id.get().to_ne_bytes())
    }
}

/// A Linux stack trace map. Reuse one [`Self::value_size`]-byte buffer
/// for every lookup. Prefer reading after detaching the producers. Each
/// key belongs to this map alone and can change if a writer reuses IDs.
#[derive(Debug)]
pub struct StackTraces {
    /// Owned map descriptor, shared with any loaded programs.
    map: MapData,

    /// Checked at conversion, immutable for this descriptor.
    shape: Shape,
}

impl TryFrom<MapData> for StackTraces {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        let shape = Shape::check(map.spec().layout)?;
        Ok(Self { map, shape })
    }
}

impl StackTraces {
    /// Frame representation selected by this map's creation flags.
    #[must_use]
    pub fn format(&self) -> Format {
        self.shape.format
    }

    /// Exact byte width to provide to [`Self::read`].
    #[must_use]
    pub fn value_size(&self) -> usize {
        self.shape.width
    }

    /// Maximum number of returned frames per call chain.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.value_size() / self.format().width()
    }

    /// Fetch and decode a trace in caller-owned storage. A missing or
    /// deleted key returns [`io::ErrorKind::NotFound`].
    ///
    /// # Errors
    ///
    /// Rejects a wrong buffer size, an out-of-range key, a failed
    /// lookup or an invalid frame status.
    pub fn read<'a>(&self, id: Id, buffer: &'a mut [u8]) -> io::Result<Frames<'a>> {
        let key = self.shape.key(id)?;
        if buffer.len() != self.value_size() {
            return Err(invalid("wrong stack trace buffer width"));
        }

        // SAFETY: Shape checked map type and key width against this FD.
        // The output length equals its exact, non-per-CPU value size.
        unsafe { sys::lookup(self.map.as_fd(), &key, buffer, 0)? };
        Frames::parse(self.format(), buffer)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    /// Walk populated buckets, starting with `None`. A missing previous
    /// ID can restart enumeration. Stop writers and collect keys before
    /// deleting, or bound the number of steps.
    ///
    /// # Errors
    ///
    /// Reports invalid keys and kernel errors other than end-of-map.
    pub fn next_id(&self, previous: Option<Id>) -> io::Result<Option<Id>> {
        let key = previous.map(|id| self.shape.key(id)).transpose()?;
        let mut out = [0; 4];

        // SAFETY: Both keys have the map's validated four-byte width.
        match unsafe {
            sys::next_key(
                self.map.as_fd(),
                key.as_ref().map(<[_; 4]>::as_slice),
                &mut out,
            )
        } {
            Ok(()) => {
                let id = Id::from_helper(i64::from(u32::from_ne_bytes(out)))
                    .map_err(|_| invalid("invalid stack ID"))?;
                self.shape.key(id)?;
                Ok(Some(id))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Release an entry after all samples referring to it have been
    /// consumed. A future capture may reuse the same number.
    ///
    /// # Errors
    ///
    /// Returns an invalid key, missing key or kernel permission error.
    pub fn delete(&self, id: Id) -> io::Result<()> {
        let key = self.shape.key(id)?;

        // SAFETY: The map's key size is four bytes.
        unsafe { sys::delete(self.map.as_fd(), &key) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: Layout = Layout {
        kind: 7,
        key_size: 4,
        value_size: 128,
        max_entries: 5,
        flags: 0,
    };

    #[test]
    fn only_readable_whole_stack_values_can_be_looked_up() {
        let plain = Shape::check(BASE).unwrap();
        assert_eq!(plain.format, Format::Addresses);
        assert_eq!(
            plain.key(Id::from_helper(7).unwrap()).unwrap(),
            7u32.to_ne_bytes()
        );
        assert!(plain.key(Id::from_helper(8).unwrap()).is_err());
        let ids = Shape::check(Layout {
            flags: 32 | 8,
            ..BASE
        })
        .unwrap();
        assert_eq!(ids.format, Format::BuildIds);
        for invalid in [
            Layout { kind: 2, ..BASE },
            Layout {
                key_size: 8,
                ..BASE
            },
            Layout {
                value_size: 0,
                ..BASE
            },
            Layout {
                value_size: 7,
                ..BASE
            },
            Layout {
                flags: 32,
                value_size: 16,
                ..BASE
            },
            Layout {
                max_entries: 0,
                ..BASE
            },
            Layout {
                max_entries: u32::MAX,
                ..BASE
            },
            Layout { flags: 16, ..BASE },
            Layout {
                flags: 1 << 30,
                ..BASE
            },
        ] {
            assert!(Shape::check(invalid).is_err(), "{invalid:?}");
        }
    }
}
