//! Maps with a separate value for each CPU.

use std::io;
use std::marker::PhantomData;
use std::os::fd::AsFd;
use std::sync::{Mutex, PoisonError};

use super::batch::{self, BatchError, Entries, Widths};
use super::{MapData, Update, cpus, impl_map, mismatch, receive, slot_bound};
use crate::Plain;
use crate::maps::Mismatch;
use crate::sys::{self, invalid};
use crate::uapi::MapType;

/// Store one value for all CPUs (`BPF_F_ALL_CPUS`).
const ALL_CPUS: u64 = 1 << 4;

/// Values of all CPUs, as Linux packs them.
#[derive(Debug)]
pub(super) struct Packed {
    /// CPUs that this machine can have, in ascending order.
    cpus: Vec<u32>,

    /// CPU numbers that the kernel can use at most.
    slots: usize,

    /// Bytes from one value to the next.
    stride: usize,

    /// Bytes of one value.
    width: usize,

    /// Reusable buffer sized for one packed per-CPU syscall.
    scratch: Mutex<Box<[u8]>>,
}

impl Packed {
    /// Check the width and find out about the CPUs.
    fn new<V: Plain>(map: &MapData) -> io::Result<Self> {
        let width = size_of::<V>();
        if width == 0 || map.0.layout.value_size as usize != width {
            return Err(mismatch(Mismatch::ValueSize));
        }
        let cpus = cpus()?;
        let slots =
            slot_bound(sys::affinity).ok_or_else(|| invalid("kernel CPU bound unavailable"))?;
        if cpus.last().is_some_and(|&cpu| cpu as usize >= slots) {
            return Err(invalid("CPU list exceeds kernel mask"));
        }
        let stride = width.next_multiple_of(8);
        Ok(Self {
            cpus,
            slots,
            stride,
            width,
            scratch: Mutex::new(vec![0; stride * slots].into_boxed_slice()),
        })
    }

    /// Bytes of the entries when Linux copies several of them.
    pub(super) fn widths(&self, key: usize) -> Widths {
        Widths {
            key,
            value: self.stride * self.cpus.len(),
            room: self.stride * self.slots,
        }
    }

    /// Flags to use the value of this CPU alone (`BPF_F_CPU`). Before 7.3,
    /// Linux does not notice a CPU in a gap of the possible ones.
    fn one(&self, cpu: u32) -> io::Result<u64> {
        self.cpus
            .binary_search(&cpu)
            .map(|_| u64::from(cpu) << 32 | 1 << 3)
            .map_err(|_| invalid("CPU is not possible on this machine"))
    }

    /// Room for every CPU that the kernel can use, whatever `/sys` says.
    fn buffer(&self) -> Vec<u8> {
        vec![0; self.stride * self.slots]
    }

    /// One value for each entry of `cpus`.
    pub(super) fn unpack<V: Plain>(&self, bytes: &[u8]) -> Vec<V> {
        bytes
            .chunks_exact(self.stride)
            .take(self.cpus.len())
            .map(|slot| V::decode(&slot[..self.width]).expect("checked width"))
            .collect()
    }

    /// The reverse of [`Self::unpack`].
    pub(super) fn pack<V: Plain>(&self, values: &[V]) -> io::Result<Vec<u8>> {
        if values.len() != self.cpus.len() {
            return Err(invalid("expected one value per possible CPU"));
        }
        let mut bytes = self.buffer();
        for (slot, value) in bytes.chunks_exact_mut(self.stride).zip(values) {
            slot[..self.width].copy_from_slice(value.as_bytes());
        }
        Ok(bytes)
    }

    fn lookup<V: Plain>(&self, map: &MapData, key: &[u8]) -> io::Result<Vec<V>> {
        let mut bytes = self.scratch.lock().unwrap_or_else(PoisonError::into_inner);

        // SAFETY: The callers checked a per-CPU kind and the key. The buffer
        // has a rounded value for every CPU that the kernel can have.
        unsafe { sys::lookup(map.as_fd(), key, &mut bytes, 0) }?;
        Ok(self.unpack(&bytes))
    }

    fn update<V: Plain>(
        &self,
        map: &MapData,
        key: &[u8],
        values: &[V],
        mode: Update,
    ) -> io::Result<()> {
        if values.len() != self.cpus.len() {
            return Err(invalid("expected one value per possible CPU"));
        }
        let mut bytes = self.scratch.lock().unwrap_or_else(PoisonError::into_inner);
        for (slot, value) in bytes.chunks_exact_mut(self.stride).zip(values) {
            slot[..self.width].copy_from_slice(value.as_bytes());
        }

        // SAFETY: As for `lookup`.
        unsafe { sys::update(map.as_fd(), key, &bytes, mode as u64) }
    }

    fn lookup_on<V: Plain>(&self, map: &MapData, key: &[u8], cpu: u32) -> io::Result<V> {
        let place = self.one(cpu)?;

        // SAFETY: The callers checked a per-CPU kind and the key. With a flag
        // for one CPU, Linux copies one value without rounding its width.
        // Versions without the flag refuse it before they copy.
        receive(|out| unsafe { sys::lookup(map.as_fd(), key, out, place) })
    }

    fn update_on<V: Plain>(
        &self,
        map: &MapData,
        key: &[u8],
        value: &V,
        place: u64,
    ) -> io::Result<()> {
        let mut bytes = self.scratch.lock().unwrap_or_else(PoisonError::into_inner);
        bytes[..self.width].copy_from_slice(value.as_bytes());

        // SAFETY: As for `lookup`. Linux reads the first value only, but
        // versions without the flags read all of them before they refuse.
        unsafe { sys::update(map.as_fd(), key, &bytes, place) }
    }
}

/// Array with a value of type `V` for each CPU at each index.
///
/// A list of values has one for each CPU in [`Self::cpus`], in that order.
/// For counters see [`PerCpuCounters`](super::PerCpuCounters), which does not
/// allocate.
#[derive(Debug)]
pub struct PerCpuArray<V> {
    /// Checked map.
    map: MapData,

    /// Layout of all values of an index.
    packed: Packed,

    /// Values exist only in the kernel.
    value: PhantomData<fn() -> V>,
}

impl_map!(PerCpuArray<V>, map);

impl<V: Plain> TryFrom<MapData> for PerCpuArray<V> {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        map.array(MapType::PerCpuArray.number(), size_of::<V>())?;
        Ok(Self {
            packed: Packed::new::<V>(&map)?,
            map,
            value: PhantomData,
        })
    }
}

impl<V: Plain> PerCpuArray<V> {
    /// Use another type of the same width, for example instead of the byte
    /// array of generated bindings.
    ///
    /// # Errors
    ///
    /// Rejects another width.
    pub fn typed<V2: Plain>(&self) -> io::Result<PerCpuArray<V2>> {
        self.map.clone().try_into()
    }

    /// CPUs that this machine can have, including those that are offline.
    #[must_use]
    pub fn cpus(&self) -> &[u32] {
        &self.packed.cpus
    }

    /// Copy the values of all CPUs. They can change during the copy.
    ///
    /// # Errors
    ///
    /// Returns index and kernel lookup errors.
    pub fn get(&self, index: u32) -> io::Result<Vec<V>> {
        self.packed.lookup(&self.map, &self.map.index(index)?)
    }

    /// Replace the values of all CPUs.
    ///
    /// # Errors
    ///
    /// Returns index and kernel update errors, and rejects another number of
    /// values.
    pub fn set(&self, index: u32, values: &[V]) -> io::Result<()> {
        let key = self.map.index(index)?;
        self.packed.update(&self.map, &key, values, Update::Any)
    }

    /// Copy the value of one CPU. Needs Linux 7.0 or later.
    ///
    /// # Errors
    ///
    /// Returns index and kernel lookup errors, also for a CPU that this
    /// machine cannot have.
    pub fn get_on(&self, index: u32, cpu: u32) -> io::Result<V> {
        self.packed
            .lookup_on(&self.map, &self.map.index(index)?, cpu)
    }

    /// Replace the value of one CPU. Needs Linux 7.0 or later.
    ///
    /// # Errors
    ///
    /// As for [`get_on`](Self::get_on).
    pub fn set_on(&self, index: u32, cpu: u32, value: &V) -> io::Result<()> {
        let place = self.packed.one(cpu)?;
        self.packed
            .update_on(&self.map, &self.map.index(index)?, value, place)
    }

    /// Store the same value for every CPU. Needs Linux 7.0 or later.
    ///
    /// # Errors
    ///
    /// Returns index and kernel update errors.
    pub fn fill(&self, index: u32, value: &V) -> io::Result<()> {
        self.packed
            .update_on(&self.map, &self.map.index(index)?, value, ALL_CPUS)
    }

    /// Copy the values of all CPUs at every index, many with each system call.
    /// Needs Linux 5.13 or later.
    ///
    /// # Errors
    ///
    /// Returns kernel lookup errors.
    pub fn get_all(&self) -> io::Result<Vec<Vec<V>>> {
        Entries::<u32, Vec<V>>::per_cpu(&self.map, &self.packed, false)
            .map(|entry| Ok(entry?.1))
            .collect()
    }

    /// Replace the values of all CPUs at every index with one system call.
    /// Needs Linux 5.13 or later.
    ///
    /// # Errors
    ///
    /// Returns kernel update errors, and rejects another number of indexes or
    /// values.
    pub fn set_all(&self, values: &[Vec<V>]) -> io::Result<()> {
        batch::check_length(&self.map, values.len())?;
        let entries = batch::indexed(values);
        Ok(batch::update_per_cpu(&self.map, &self.packed, &entries)?)
    }
}

/// Hash map with a value of type `V` for each CPU at each key.
///
/// It also opens the deprecated storage of cgroups with a value for each
/// CPU, whose key is the ID of a cgroup as a `u64`. Linux creates and removes
/// its entries, so there `delete` fails.
#[derive(Debug)]
pub struct PerCpuHashMap<K, V> {
    /// Checked map.
    map: MapData,

    /// Layout of all values of a key.
    packed: Packed,

    /// Keys and values exist only in the kernel.
    entry: PhantomData<fn(K) -> V>,
}

impl_map!(PerCpuHashMap<K, V>, map);

impl<K: Plain, V: Plain> TryFrom<MapData> for PerCpuHashMap<K, V> {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        const PER_CPU_HASH_KINDS: [u32; 3] = [
            MapType::PerCpuHash.number(),
            MapType::LruPerCpuHash.number(),
            MapType::PerCpuAttachedStorage.number(),
        ];
        let layout = map.0.layout;
        let width = size_of::<K>();
        if !PER_CPU_HASH_KINDS.contains(&layout.kind) {
            return Err(mismatch(Mismatch::Kind));
        }
        if width == 0 || layout.key_size as usize != width {
            return Err(mismatch(Mismatch::KeySize));
        }
        Ok(Self {
            packed: Packed::new::<V>(&map)?,
            map,
            entry: PhantomData,
        })
    }
}

impl<K: Plain, V: Plain> PerCpuHashMap<K, V> {
    /// Use other types of the same widths, for example instead of the byte
    /// arrays of generated bindings.
    ///
    /// # Errors
    ///
    /// Rejects other widths.
    pub fn typed<K2: Plain, V2: Plain>(&self) -> io::Result<PerCpuHashMap<K2, V2>> {
        self.map.clone().try_into()
    }

    /// CPUs that this machine can have, including those that are offline.
    #[must_use]
    pub fn cpus(&self) -> &[u32] {
        &self.packed.cpus
    }

    /// Copy the values of all CPUs. They can change during the copy.
    ///
    /// # Errors
    ///
    /// Returns missing-key and kernel lookup errors.
    pub fn get(&self, key: &K) -> io::Result<Vec<V>> {
        self.packed.lookup(&self.map, key.as_bytes())
    }

    /// Insert or replace the values of all CPUs.
    ///
    /// # Errors
    ///
    /// Returns kernel update errors, and rejects another number of values.
    pub fn update(&self, key: &K, values: &[V], mode: Update) -> io::Result<()> {
        self.packed.update(&self.map, key.as_bytes(), values, mode)
    }

    /// Copy the value of one CPU. Needs Linux 7.0 or later.
    ///
    /// # Errors
    ///
    /// Returns missing-key and kernel lookup errors, also for a CPU that this
    /// machine cannot have.
    pub fn get_on(&self, key: &K, cpu: u32) -> io::Result<V> {
        self.packed.lookup_on(&self.map, key.as_bytes(), cpu)
    }

    /// Insert or replace the value of one CPU. In a new entry, the other CPUs
    /// start with zeros. Linux makes no new entries in cgroup storage. Needs
    /// Linux 7.0 or later.
    ///
    /// # Errors
    ///
    /// Returns kernel update errors, also for a CPU that this machine cannot
    /// have.
    pub fn update_on(&self, key: &K, cpu: u32, value: &V) -> io::Result<()> {
        let place = self.packed.one(cpu)?;
        self.packed
            .update_on(&self.map, key.as_bytes(), value, place)
    }

    /// Insert or replace an entry with the same value for every CPU. Linux
    /// makes no new entries in cgroup storage. Needs Linux 7.0 or later.
    ///
    /// # Errors
    ///
    /// Returns kernel update errors.
    pub fn fill(&self, key: &K, value: &V) -> io::Result<()> {
        self.packed
            .update_on(&self.map, key.as_bytes(), value, ALL_CPUS)
    }

    /// Fetch a key, starting at `None`. Mutation can restart a walk.
    ///
    /// # Errors
    ///
    /// Reports kernel failures other than the end of the walk.
    pub fn next_key(&self, previous: Option<&K>) -> io::Result<Option<K>> {
        self.map.following(previous)
    }

    /// Remove a key and the values of all CPUs.
    ///
    /// # Errors
    ///
    /// Returns a missing key or another kernel deletion error.
    pub fn delete(&self, key: &K) -> io::Result<()> {
        // SAFETY: The key has the width that was checked for this map.
        unsafe { sys::delete(self.map.as_fd(), key.as_bytes()) }
    }

    /// Copy every entry, many with each system call. Needs Linux 5.6 or
    /// later.
    ///
    /// An item is an error if Linux stops, and nothing follows it. That can be
    /// `Unsupported` for the deprecated storage of cgroups.
    pub fn entries(&self) -> Entries<'_, K, Vec<V>> {
        Entries::per_cpu(&self.map, &self.packed, false)
    }

    /// Remove every entry and get what was in it. A program that counts into
    /// the map meanwhile starts a new entry. It can lose a change that it makes
    /// through a [`Slot`](crate::producer::maps::Slot) which it got just before
    /// the removal, as with any other way to remove an entry.
    ///
    /// Linux removes a group of entries each time that the iterator needs more.
    /// Entries of the last group that you do not take are lost, and those of
    /// later groups stay in the map.
    ///
    /// Errors are as for [`entries`](Self::entries).
    pub fn drain(&self) -> Entries<'_, K, Vec<V>> {
        Entries::per_cpu(&self.map, &self.packed, true)
    }

    /// Insert or replace several entries, in this order and with one system
    /// call. Needs Linux 5.6 or later. The deprecated storage of cgroups is
    /// `Unsupported`.
    ///
    /// # Errors
    ///
    /// Stops at the first entry that Linux refuses. The error has the number
    /// of those before it, which stay in the map.
    pub fn update_many(&self, entries: &[(K, Vec<V>)]) -> Result<(), BatchError> {
        batch::update_per_cpu(&self.map, &self.packed, entries)
    }

    /// Remove several keys with one system call. The kinds and versions are as
    /// for [`update_many`](Self::update_many).
    ///
    /// # Errors
    ///
    /// Stops at the first key that is missing or that Linux refuses. The error
    /// has the number of those before it, which are gone.
    pub fn delete_many(&self, keys: &[K]) -> Result<(), BatchError> {
        batch::delete(&self.map, keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_keep_the_kernels_stride_and_stay_with_their_cpu() {
        let packed = Packed {
            cpus: vec![0, 1, 5],
            slots: 64,
            stride: 16,
            width: 12,
            scratch: Mutex::new(vec![0; 16 * 64].into_boxed_slice()),
        };
        let values = [[1u32, 2, 3], [4, 5, 6], [7, 8, 9]];
        let bytes = packed.pack(&values).unwrap();
        assert_eq!(bytes.len(), 16 * 64);
        assert_eq!(bytes[16..20], 4u32.to_ne_bytes());
        assert_eq!(bytes[12..16], [0; 4]);
        assert_eq!(packed.unpack::<[u32; 3]>(&bytes), values);
        assert!(packed.pack(&values[..2]).is_err());
    }
}
