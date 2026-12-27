//! Load and operate on Linux eBPF objects using Aya.

use aya::maps::{MapData, MapError, PerCpuArray};

/// Read a per-CPU counter, saturating the sum if individual CPU totals
/// would overflow the result. CPUs need not be sampled simultaneously.
///
/// # Errors
///
/// Returns the map error if the index is invalid or the per-CPU values cannot be read.
pub fn counter(array: &PerCpuArray<MapData, u64>, index: u32) -> Result<u64, MapError> {
    let values = array.get(&index, 0)?;
    Ok(crate::counters::total(values.iter().copied()))
}

/// Reject modes that allow the producer to replace a borrowed payload.
/// Linux introduced `BPF_F_RB_OVERWRITE` after Aya's generated bindings.
///
/// # Errors
///
/// Rejects unknown map types, non-ring maps and rings with overwrite enabled.
pub fn check_ring(info: &aya::maps::MapInfo) -> Result<(), MapError> {
    const BPF_F_RB_OVERWRITE: u32 = 1 << 19;
    let kind = info.map_type()?;
    if kind != aya::maps::MapType::RingBuf {
        return Err(MapError::InvalidMapType {
            map_type: kind as u32,
        });
    }
    if info.map_flags() & BPF_F_RB_OVERWRITE != 0 {
        return Err(MapError::UnsupportedMapFlags {
            flags: info.map_flags(),
            reason: "borrowed records require a non-overwriting ring",
        });
    }
    Ok(())
}

/// Open the map behind a pin, retaining its kernel type.
///
/// # Errors
///
/// Fails if the pin cannot be opened or its kernel map type cannot be decoded.
pub fn pinned_map(path: impl AsRef<std::path::Path>) -> Result<aya::maps::Map, MapError> {
    MapData::from_pin(path).and_then(aya::maps::Map::from_map_data)
}

/// Open and check a typed map in one operation.
///
/// # Errors
///
/// Returns the pin error or the requested type’s map conversion error.
pub fn typed_pin<M: TryFrom<aya::maps::Map, Error = MapError>>(
    path: impl AsRef<std::path::Path>,
) -> Result<M, MapError> {
    pinned_map(path)?.try_into()
}

/// A program array has asymmetric access. Writes take a program descriptor,
/// reads yield a kernel program ID. The descriptor is retained across both.
pub struct ProgramTable {
    /// Checked program array with exclusive access for updates.
    map: aya::maps::Map,

    /// Number of addressable entries.
    entries: u32,
}

impl ProgramTable {
    /// Open a pinned program array.
    ///
    /// # Errors
    ///
    /// Fails if the pin cannot be opened or the map fails [`Self::new`] validation.
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<Self, MapError> {
        Self::new(MapData::from_pin(path)?)
    }

    /// Validate the actual kernel type and both widths before permitting
    /// any reads. Map metadata is immutable for the fd's lifetime.
    ///
    /// # Errors
    ///
    /// Fails for unreadable metadata, the wrong map type or incompatible key or value
    /// widths.
    pub fn new(data: MapData) -> Result<Self, MapError> {
        let info = data.info()?;
        let kind = info.map_type()?;
        if kind != aya::maps::MapType::ProgramArray {
            return Err(MapError::InvalidMapType {
                map_type: kind as u32,
            });
        }
        let expected = size_of::<u32>();
        if info.key_size() as usize != expected {
            return Err(MapError::InvalidKeySize {
                size: info.key_size() as usize,
                expected,
            });
        }
        if info.value_size() as usize != expected {
            return Err(MapError::InvalidValueSize {
                size: info.value_size() as usize,
                expected,
            });
        }
        let map = aya::maps::Map::ProgramArray(data);
        aya::maps::ProgramArray::try_from(&map)?;
        Ok(Self {
            map,
            entries: info.max_entries(),
        })
    }

    /// Resolve a target to its kernel program ID. Empty entries are errors.
    ///
    /// # Errors
    ///
    /// Reports an out-of-range index, an empty entry or a failed kernel lookup.
    pub fn program_id(&self, index: u32) -> Result<u32, MapError> {
        if index >= self.entries {
            return Err(MapError::OutOfBounds {
                index,
                max_entries: self.entries,
            });
        }
        let aya::maps::Map::ProgramArray(data) = &self.map else {
            unreachable!("checked at construction")
        };

        // SAFETY: Construction checks the kernel type and each width. No
        // caller can replace the descriptor retained inside the table.
        unsafe { crate::inspect::program_id(data.fd(), index) }
    }

    /// Install a verified target at this index.
    ///
    /// # Errors
    ///
    /// Returns a map error if the index is invalid or the kernel rejects the program.
    pub fn set(&mut self, index: u32, program: &aya::programs::ProgramFd) -> Result<(), MapError> {
        aya::maps::ProgramArray::try_from(&mut self.map)?.set(index, program, 0)
    }
}

/// A validated, non-overwriting ring descriptor. Holding it for readiness
/// or metadata never creates a second consumer mapping.
pub struct RingMap {
    /// Non-overwriting ring retained for the reader.
    data: MapData,

    /// Kernel identity while this descriptor is open.
    id: u32,

    /// Bytes available to the producer before wrapping.
    capacity: u32,
}

impl TryFrom<aya::maps::Map> for RingMap {
    type Error = MapError;

    fn try_from(map: aya::maps::Map) -> Result<Self, MapError> {
        let aya::maps::Map::RingBuf(data) = map else {
            return Err(MapError::IoError(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "expected a BPF ring map",
            )));
        };
        let info = data.info()?;
        check_ring(&info)?;
        Ok(Self {
            data,
            id: info.id(),
            capacity: info.max_entries(),
        })
    }
}

impl RingMap {
    /// Kernel ID, valid for this map's lifetime.
    #[must_use]
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Number of bytes in the ring's data area.
    #[must_use]
    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    /// Map a single reader. It may outlive this descriptor.
    ///
    /// # Safety
    /// The caller must exclude any other consumer of this map, including
    /// through other descriptors or pins, until the reader is dropped.
    ///
    /// # Errors
    ///
    /// Returns an I/O error for invalid geometry, a misaligned consumer cursor or a
    /// failed mapping.
    pub unsafe fn reader(&self) -> std::io::Result<crate::ring::Reader> {
        // SAFETY: Kernel metadata established the type, size and stable
        // storage. The caller guarantees a single consumer.
        unsafe { crate::ring::Reader::map(self, self.capacity) }
    }
}

impl std::os::fd::AsFd for RingMap {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.data.fd().as_fd()
    }
}

impl std::os::fd::AsRawFd for RingMap {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        std::os::fd::AsFd::as_fd(self).as_raw_fd()
    }
}

/// Taking a typed map distinguishes an absent declaration from a bad map.
#[derive(Debug, thiserror::Error)]
pub enum TakeError<'a> {
    /// No such map remains in this object.
    #[error("missing eBPF map {0}")]
    Missing(&'a str),

    /// The map could not be converted to the requested type.
    #[error("opening eBPF map {0}")]
    Invalid(&'a str, #[source] MapError),
}

/// Take a named map once and convert it to the type inferred by the caller.
/// As with Aya's `take_map`, a failed conversion consumes the handle.
///
/// # Errors
///
/// Returns [`TakeError::Missing`] if the map is unavailable and [`TakeError::Invalid`] if
/// its type is incompatible.
pub fn take<'a, M: TryFrom<aya::maps::Map, Error = MapError>>(
    object: &mut aya::Ebpf,
    name: &'a str,
) -> Result<M, TakeError<'a>> {
    let map = object.take_map(name).ok_or(TakeError::Missing(name))?;
    M::try_from(map).map_err(|e| TakeError::Invalid(name, e))
}

impl TryFrom<aya::maps::Map> for ProgramTable {
    type Error = MapError;

    fn try_from(map: aya::maps::Map) -> Result<Self, MapError> {
        let aya::maps::Map::ProgramArray(data) = map else {
            return Err(MapError::IoError(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "expected a BPF program array",
            )));
        };
        Self::new(data)
    }
}
