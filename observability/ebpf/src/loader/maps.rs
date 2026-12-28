//! Map operations with kernel-checked widths and command-specific ABIs.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::path::Path;
use std::sync::Arc;

use crate::maps::{Layout, Spec};
use crate::program::ProgramFd;
use crate::sys::{self, invalid};

/// Immutable properties of one live map descriptor.
#[derive(Debug)]
struct Handle {
    /// Own the same descriptor used to determine the ABI.
    fd: OwnedFd,

    /// Kernel ID for the lifetime of this handle.
    id: u32,

    /// Kernel name, excluding the first NUL.
    name: Vec<u8>,

    /// Widths and flags reported by the kernel.
    layout: Layout,
}

/// A shared, owned Linux map descriptor. Only ordinary hash, LRU hash
/// and array maps support the byte operations on this type.
#[derive(Clone, Debug)]
pub struct MapData(Arc<Handle>);

impl AsFd for MapData {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.fd.as_fd()
    }
}

pub use crate::maps::Update;

fn widths(layout: Layout, key: usize, value: usize) -> io::Result<()> {
    if !matches!(layout.kind, 1 | 2 | 9)
        || layout.key_size as usize != key
        || layout.value_size as usize != value
    {
        return Err(invalid(
            "expected hash or array with matching key and value widths",
        ));
    }
    Ok(())
}

impl MapData {
    pub(super) fn from_fd(fd: OwnedFd) -> io::Result<Self> {
        let (info, _) = sys::info::<40>(fd.as_fd(), 40)?;
        let flags = sys::map_flags(fd.as_fd(), info.word(20))?;
        let name = info.0[24..40]
            .split(|&b| b == 0)
            .next()
            .unwrap_or_default()
            .to_owned();
        Ok(Self(Arc::new(Handle {
            fd,
            id: info.word(4),
            name,
            layout: Layout {
                kind: info.word(0),
                key_size: info.word(8),
                value_size: info.word(12),
                max_entries: info.word(16),
                flags,
            },
        })))
    }

    /// Linux ID while the map is alive.
    #[must_use]
    pub fn id(&self) -> u32 {
        self.0.id
    }

    /// Physical kernel name and layout, including actual capacity. The
    /// flags include the descriptor's current read/write restrictions.
    #[must_use]
    pub fn spec(&self) -> Spec<'_> {
        Spec {
            name: &self.0.name,
            layout: self.0.layout,
        }
    }

    /// Create a bpffs pin without replacing an existing path.
    ///
    /// # Errors
    ///
    /// Returns the kernel or path error.
    pub fn pin(&self, path: impl AsRef<Path>) -> io::Result<()> {
        sys::pin(self.as_fd(), path.as_ref())
    }

    /// Copy a single hash or array value. A missing key yields `NotFound`.
    ///
    /// # Errors
    ///
    /// Rejects unsupported map types, incorrect widths or a failed lookup.
    pub fn lookup(&self, key: &[u8], value: &mut [u8]) -> io::Result<()> {
        widths(self.0.layout, key.len(), value.len())?;

        // SAFETY: Both widths and the ordinary map ABI were checked on this FD.
        unsafe { sys::lookup(self.as_fd(), key, value, 0) }
    }

    /// Write a single hash or array value.
    ///
    /// # Errors
    ///
    /// Rejects unsupported map types, incorrect widths or a failed update.
    pub fn update(&self, key: &[u8], value: &[u8], mode: Update) -> io::Result<()> {
        widths(self.0.layout, key.len(), value.len())?;

        // SAFETY: Exact key and value widths for a non-per-CPU ordinary map.
        unsafe { sys::update(self.as_fd(), key, value, mode as u64) }
    }

    /// Copy the next hash key into `out`. Start with `None`. Returns
    /// false at the end or for an empty map. Order is unspecified.
    ///
    /// A missing previous key restarts the walk. Serialize mutation or
    /// bound the number of steps. Collect keys before deleting them.
    ///
    /// # Errors
    ///
    /// Rejects non-hash maps, incorrect key widths and kernel failures.
    pub fn next_key(&self, previous: Option<&[u8]>, out: &mut [u8]) -> io::Result<bool> {
        self.hash_key(out)?;
        if let Some(key) = previous {
            self.hash_key(key)?;
        }

        // SAFETY: Both key widths were checked against this hash map.
        match unsafe { sys::next_key(self.as_fd(), previous, out) } {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn hash_key(&self, key: &[u8]) -> io::Result<()> {
        if !matches!(self.0.layout.kind, 1 | 9) || key.len() != self.0.layout.key_size as usize {
            return Err(invalid("expected hash with matching key width"));
        }
        Ok(())
    }

    /// Remove an ordinary hash or LRU hash entry.
    ///
    /// # Errors
    ///
    /// Rejects other kinds, incorrect widths and kernel errors.
    pub fn delete(&self, key: &[u8]) -> io::Result<()> {
        self.hash_key(key)?;

        // SAFETY: The hash's key width was checked above.
        unsafe { sys::delete(self.as_fd(), key) }
    }

    fn array(&self, kind: u32, width: usize) -> io::Result<()> {
        let layout = self.0.layout;
        if layout.kind != kind || layout.key_size != 4 || layout.value_size as usize != width {
            return Err(invalid("unexpected array type or width"));
        }
        Ok(())
    }

    fn index(&self, index: u32) -> io::Result<[u8; 4]> {
        if index >= self.0.layout.max_entries {
            return Err(invalid("array index out of bounds"));
        }
        Ok(index.to_ne_bytes())
    }
}

/// Open the exact map behind a bpffs pin. Requires procfs for FD identity.
///
/// # Errors
///
/// Rejects non-map pins or an inaccessible descriptor.
pub fn pinned_map(path: impl AsRef<Path>) -> io::Result<MapData> {
    MapData::from_fd(sys::pinned_map(path.as_ref(), 0)?)
}

/// Open a pinned map and require the requested typed ABI.
///
/// # Errors
///
/// Rejects missing pins and incompatible maps.
pub fn typed_pin<M: TryFrom<MapData, Error = io::Error>>(path: impl AsRef<Path>) -> io::Result<M> {
    pinned_map(path)?.try_into()
}

/// Fixed-width byte keys and values in an ordinary or LRU hash map.
/// A missing key reports [`io::ErrorKind::NotFound`]. As with arrays,
/// choose modest widths for the returned stack-allocated values.
#[derive(Debug)]
pub struct HashMap<const K: usize, const V: usize>(MapData);

impl<const K: usize, const V: usize> TryFrom<MapData> for HashMap<K, V> {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        let layout = map.spec().layout;
        if !matches!(layout.kind, 1 | 9) || K == 0 || V == 0 {
            return Err(invalid("expected ordinary hash or LRU hash"));
        }
        widths(layout, K, V)?;
        Ok(Self(map))
    }
}

impl<const K: usize, const V: usize> HashMap<K, V> {
    /// Copy one exact-width value.
    ///
    /// # Errors
    ///
    /// Returns missing-key and kernel lookup errors.
    pub fn get(&self, key: &[u8; K]) -> io::Result<[u8; V]> {
        let mut bytes = [0; V];
        self.0.lookup(key, &mut bytes)?;
        Ok(bytes)
    }

    /// Insert or replace according to the specified existence policy.
    ///
    /// # Errors
    ///
    /// Propagates Linux update errors including a violated policy.
    pub fn update(&self, key: &[u8; K], value: &[u8; V], mode: Update) -> io::Result<()> {
        self.0.update(key, value, mode)
    }

    /// Fetch a key, starting at `None`. Mutation can restart a walk.
    /// Collect keys before deleting or bound the number of iterations.
    ///
    /// # Errors
    ///
    /// Reports kernel failures other than the end of the walk.
    pub fn next_key(&self, previous: Option<&[u8; K]>) -> io::Result<Option<[u8; K]>> {
        let mut key = [0; K];
        let found = self
            .0
            .next_key(previous.map(<[u8; K]>::as_slice), &mut key)?;
        Ok(found.then_some(key))
    }

    /// Remove a key and its value.
    ///
    /// # Errors
    ///
    /// Returns a missing key or another kernel deletion error.
    pub fn delete(&self, key: &[u8; K]) -> io::Result<()> {
        self.0.delete(key)
    }
}

/// A plain array whose values have an exact byte width.
#[derive(Debug)]
pub struct Array<const N: usize>(MapData);

impl<const N: usize> TryFrom<MapData> for Array<N> {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        map.array(2, N)?;
        Ok(Self(map))
    }
}

impl<const N: usize> Array<N> {
    /// Read one element, excluding kernel alignment padding.
    ///
    /// # Errors
    ///
    /// Returns index and kernel lookup errors.
    pub fn get(&self, index: u32) -> io::Result<[u8; N]> {
        let mut value = [0; N];
        self.0.lookup(&self.0.index(index)?, &mut value)?;
        Ok(value)
    }

    /// Replace an element.
    ///
    /// # Errors
    ///
    /// Returns index and kernel update errors.
    pub fn set(&self, index: u32, value: &[u8; N]) -> io::Result<()> {
        self.0.update(&self.0.index(index)?, value, Update::Any)
    }
}

/// A validated program array. Reads yield IDs, writes require live FDs.
#[derive(Debug)]
pub struct ProgramTable(MapData);

impl TryFrom<MapData> for ProgramTable {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        map.array(3, 4)?;
        Ok(Self(map))
    }
}

impl ProgramTable {
    /// Open a pinned program table.
    ///
    /// # Errors
    ///
    /// Returns pin or layout errors.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        typed_pin(path)
    }

    /// Read a kernel program ID. An empty slot yields `NotFound`.
    ///
    /// # Errors
    ///
    /// Returns index and kernel lookup errors.
    pub fn program_id(&self, index: u32) -> io::Result<u32> {
        let key = self.0.index(index)?;
        let mut out = [0; 4];

        // SAFETY: BPF_MAP_TYPE_PROG_ARRAY has a u32 key and returns a u32 ID.
        unsafe { sys::lookup(self.0.as_fd(), &key, &mut out, 0) }?;
        Ok(u32::from_ne_bytes(out))
    }

    /// Install a previously verified program as a tail-call target.
    ///
    /// # Errors
    ///
    /// Returns index and kernel update errors.
    pub fn set(&self, index: u32, program: &ProgramFd) -> io::Result<()> {
        let key = self.0.index(index)?;
        let fd = program.as_fd().as_raw_fd().to_ne_bytes();

        // SAFETY: This checked program array takes a four-byte FD and
        // the program stays live for the duration of the syscall.
        unsafe { sys::update(self.0.as_fd(), &key, &fd, 0) }
    }

    /// Remove a target.
    ///
    /// # Errors
    ///
    /// Reports an invalid or empty slot or kernel refusal.
    pub fn clear(&self, index: u32) -> io::Result<()> {
        let key = self.0.index(index)?;

        // SAFETY: Checked four-byte program array key.
        unsafe { sys::delete(self.0.as_fd(), &key) }
    }
}

/// A per-CPU array of 64-bit counters. Resolve the possible CPU set once.
#[derive(Debug)]
pub struct PerCpuCounters {
    /// Checked array with u32 keys and u64 values.
    map: MapData,

    /// Include offline CPUs, which can retain values.
    cpus: Vec<u32>,
}

fn possible_cpus(input: &str) -> io::Result<Vec<u32>> {
    let parse = |part: &str| {
        part.parse::<u32>()
            .map_err(|_| invalid("invalid CPU number"))
    };
    let mut cpus = Vec::new();
    for range in input.trim().split(',') {
        let (first, last) = range.split_once('-').unwrap_or((range, range));
        let (first, last) = (parse(first)?, parse(last)?);
        if last >= 1 << 20 || first > last || cpus.last().is_some_and(|&prev| prev >= first) {
            return Err(invalid("invalid possible CPU set"));
        }
        cpus.extend(first..=last);
    }
    Ok(cpus)
}

impl TryFrom<MapData> for PerCpuCounters {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        map.array(6, 8)?;
        let cpus = possible_cpus(&std::fs::read_to_string(
            "/sys/devices/system/cpu/possible",
        )?)?;
        Ok(Self { map, cpus })
    }
}

impl PerCpuCounters {
    /// Read one CPU using `BPF_F_CPU`. Kernels without this flag return
    /// an error. No user-provided CPU count determines a kernel copy size.
    ///
    /// # Errors
    ///
    /// Returns index, CPU selection or kernel lookup errors.
    pub fn get(&self, index: u32, cpu: u32) -> io::Result<u64> {
        let key = self.map.index(index)?;
        let mut value = [0; 8];
        let flags = (u64::from(cpu) << 32) | 8;

        // SAFETY: BPF_F_CPU selects exactly one 8-byte value on this
        // validated per-CPU array. Unsupported flags fail the syscall.
        unsafe { sys::lookup(self.map.as_fd(), &key, &mut value, flags) }?;
        Ok(u64::from_ne_bytes(value))
    }
}

/// Sum all possible CPUs, saturating on overflow. Samples can differ in time.
///
/// # Errors
///
/// Returns the first lookup failure, including lack of `BPF_F_CPU` support.
pub fn counter(array: &PerCpuCounters, index: u32) -> io::Result<u64> {
    array.cpus.iter().try_fold(0u64, |sum, &cpu| {
        Ok(sum.saturating_add(array.get(index, cpu)?))
    })
}

/// Reject any mode in which a producer can replace a borrowed payload.
///
/// # Errors
///
/// Returns an error for a non-ring or an overwrite ring.
pub fn check_ring(layout: Layout) -> io::Result<()> {
    if layout.kind != 27
        || layout.flags & (1 << 19) != 0
        || layout.key_size != 0
        || layout.value_size != 0
    {
        return Err(invalid("expected non-overwriting BPF ring"));
    }
    Ok(())
}

/// A non-overwriting ring descriptor. Readiness checks never map a reader.
#[derive(Debug)]
pub struct RingMap(MapData);

impl TryFrom<MapData> for RingMap {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        check_ring(map.0.layout)?;
        Ok(Self(map))
    }
}

impl AsFd for RingMap {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl AsRawFd for RingMap {
    fn as_raw_fd(&self) -> RawFd {
        self.as_fd().as_raw_fd()
    }
}

impl RingMap {
    /// Kernel ID while this map is live.
    #[must_use]
    pub fn id(&self) -> u32 {
        self.0.id()
    }

    /// Bytes in the data area.
    #[must_use]
    pub fn capacity(&self) -> u32 {
        self.0.spec().layout.max_entries
    }

    /// Map a reader that may outlive this descriptor.
    ///
    /// # Safety
    ///
    /// The caller must exclude other consumers, including through pins
    /// and duplicate descriptors, until the reader is dropped.
    ///
    /// # Errors
    ///
    /// Returns mapping, geometry or cursor alignment errors.
    pub unsafe fn reader(&self) -> io::Result<crate::ring::Reader> {
        // SAFETY: This FD passed the non-overwrite and type checks.
        // The caller guarantees a single consumer.
        unsafe { crate::ring::Reader::map(self, self.capacity()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_ranges_include_offline_and_sparse_ids_once() {
        assert_eq!(possible_cpus("0-2,5,9-10\n").unwrap(), [0, 1, 2, 5, 9, 10]);
        for bad in ["", "3-2", "0-2,2", "1,1", "0-4294967295", "-1", "0,,1"] {
            assert!(possible_cpus(bad).is_err());
        }
    }

    #[test]
    fn raw_map_access_excludes_per_cpu_and_special_layouts() {
        let layout = Layout {
            kind: 2,
            key_size: 4,
            value_size: 8,
            max_entries: 10,
            flags: 0,
        };
        assert!(widths(layout, 4, 8).is_ok());
        for kind in [3, 5, 6, 10, 27, 29] {
            assert!(widths(Layout { kind, ..layout }, 4, 8).is_err());
        }
        assert!(widths(layout, 3, 8).is_err());
        assert!(widths(layout, 4, 9).is_err());
    }

    #[test]
    fn overwrite_or_non_ring_can_never_back_borrowed_records() {
        let ring = Layout {
            kind: 27,
            key_size: 0,
            value_size: 0,
            max_entries: 4096,
            flags: 0,
        };
        assert!(check_ring(ring).is_ok());
        assert!(
            check_ring(Layout {
                flags: 1 << 19,
                ..ring
            })
            .is_err()
        );
        assert!(check_ring(Layout { kind: 2, ..ring }).is_err());
    }
}
