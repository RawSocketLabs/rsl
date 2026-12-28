//! Maps with a separate value for each CPU.

use std::io;
use std::marker::PhantomData;
use std::os::fd::AsFd;

use super::{MapData, Update, cpus, impl_map, slot_bound};
use crate::Plain;
use crate::sys::{self, invalid};

/// Values of all CPUs, as Linux packs them.
#[derive(Debug)]
struct Packed {
    /// CPUs that this machine can have, in ascending order.
    cpus: Vec<u32>,

    /// CPU numbers that the kernel can use at most.
    slots: usize,

    /// Bytes from one value to the next.
    stride: usize,

    /// Bytes of one value.
    width: usize,
}

impl Packed {
    /// Check the width and find out about the CPUs.
    fn new<V: Plain>(map: &MapData) -> io::Result<Self> {
        let width = size_of::<V>();
        if width == 0 || map.0.layout.value_size as usize != width {
            return Err(invalid("expected a matching value width"));
        }
        let cpus = cpus()?;
        let slots =
            slot_bound(sys::affinity).ok_or_else(|| invalid("kernel CPU bound unavailable"))?;
        if cpus.last().is_some_and(|&cpu| cpu as usize >= slots) {
            return Err(invalid("CPU list exceeds kernel mask"));
        }
        Ok(Self {
            cpus,
            slots,
            stride: width.next_multiple_of(8),
            width,
        })
    }

    /// Room for every CPU that the kernel can use, whatever `/sys` says.
    fn buffer(&self) -> Vec<u8> {
        vec![0; self.stride * self.slots]
    }

    /// One value for each entry of `cpus`.
    fn unpack<V: Plain>(&self, bytes: &[u8]) -> Vec<V> {
        bytes
            .chunks_exact(self.stride)
            .take(self.cpus.len())
            .map(|slot| V::decode(&slot[..self.width]).expect("checked width"))
            .collect()
    }

    /// The reverse of [`Self::unpack`].
    fn pack<V: Plain>(&self, values: &[V]) -> io::Result<Vec<u8>> {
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
        let mut bytes = self.buffer();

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
        let bytes = self.pack(values)?;

        // SAFETY: As for `lookup`.
        unsafe { sys::update(map.as_fd(), key, &bytes, mode as u64) }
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
        map.array(6, size_of::<V>())?;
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
        let layout = map.0.layout;
        let width = size_of::<K>();
        if !matches!(layout.kind, 5 | 10 | 21) || width == 0 || layout.key_size as usize != width {
            return Err(invalid("expected per-CPU hash with matching key width"));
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
