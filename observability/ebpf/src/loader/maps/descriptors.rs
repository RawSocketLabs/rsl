//! Maps whose keys or values are open files of this process.

use std::io;
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd};

use super::{MapData, Update, impl_map, receive};
use crate::Plain;
use crate::program::ProgramFd;
use crate::sys::{self, invalid};

/// A map in which you store an open socket, cgroup or map under a key `K`.
///
/// | Producer | What to insert |
/// | --- | --- |
/// | `Cgroups` | a directory of the cgroup file system |
/// | `SocketMap`, `SocketHash`, `ReusePortSockets` | a socket |
/// | `XdpSockets` | an `AF_XDP` socket |
/// | `ArrayOfMaps`, `HashOfMaps` | a map from [`Object::inner_map`](super::super::Object::inner_map) |
///
/// Linux takes its own reference to a cgroup or map, so you can close yours.
/// A socket leaves the map when it closes. The key of the maps that count
/// from zero is a `u32`.
#[derive(Debug)]
pub struct Descriptors<K>(MapData, PhantomData<fn(K)>);

impl_map!(Descriptors<K>, 0);

impl<K: Plain> TryFrom<MapData> for Descriptors<K> {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        let layout = map.0.layout;
        let width = size_of::<K>();
        if !matches!(layout.kind, 8 | 12 | 13 | 15 | 17 | 18 | 20)
            || !matches!(layout.value_size, 4 | 8)
            || width == 0
            || layout.key_size as usize != width
        {
            return Err(invalid("expected a map of descriptors with this key"));
        }
        Ok(Self(map, PhantomData))
    }
}

impl<K: Plain> Descriptors<K> {
    /// Use another type of the same width, for example instead of the byte
    /// array of generated bindings.
    ///
    /// # Errors
    ///
    /// Rejects another width.
    pub fn typed<K2: Plain>(&self) -> io::Result<Descriptors<K2>> {
        self.0.clone().try_into()
    }

    /// Store what the descriptor refers to.
    ///
    /// # Errors
    ///
    /// Returns kernel errors, for example for a descriptor of another kind,
    /// or a socket in a state that the map does not take.
    pub fn insert(&self, key: &K, value: impl AsFd, mode: Update) -> io::Result<()> {
        let fd = value.as_fd().as_raw_fd();
        let map = self.0.as_fd();

        // SAFETY: These kinds take a descriptor as an integer of the width
        // that was checked. It stays open during the call.
        unsafe {
            if self.0.0.layout.value_size == 8 {
                let fd = i64::from(fd).to_ne_bytes();
                sys::update(map, key.as_bytes(), &fd, mode as u64)
            } else {
                sys::update(map, key.as_bytes(), &fd.to_ne_bytes(), mode as u64)
            }
        }
    }

    /// Remove an entry.
    ///
    /// # Errors
    ///
    /// Returns a missing key or another kernel error.
    pub fn remove(&self, key: &K) -> io::Result<()> {
        // SAFETY: The width of the key was checked.
        unsafe { sys::delete(self.0.as_fd(), key.as_bytes()) }
    }

    /// Number that identifies an entry: the ID of a map or the cookie of a
    /// socket. A missing key yields `NotFound`.
    ///
    /// # Errors
    ///
    /// Returns kernel errors. Linux cannot tell for `Cgroups` and
    /// `XdpSockets`. It reports `ENOSPC` for maps of sockets that a C program
    /// declared with values of four bytes, too short for a cookie.
    pub fn id(&self, key: &K) -> io::Result<u64> {
        let map = self.0.as_fd();

        // SAFETY: The width of the key was checked, and the value has the
        // width that was reported.
        unsafe {
            if self.0.0.layout.value_size == 8 {
                receive(|out| sys::lookup(map, key.as_bytes(), out, 0))
            } else {
                let id: u32 = receive(|out| sys::lookup(map, key.as_bytes(), out, 0))?;
                Ok(id.into())
            }
        }
    }
}

/// Encode a target with an optional second program for packets.
fn target(number: u32, program: Option<&ProgramFd>) -> [u8; 8] {
    // The kernel takes any number up to zero for "no program".
    let fd = program.map_or(-1, |program| program.as_fd().as_raw_fd());
    let mut value = [0; 8];
    value[..4].copy_from_slice(&number.to_ne_bytes());
    value[4..].copy_from_slice(&fd.to_ne_bytes());
    value
}

/// Check the common layout of the two maps below.
fn targets(map: &MapData, kinds: &[u32]) -> io::Result<()> {
    let layout = map.0.layout;
    if kinds.contains(&layout.kind) && layout.key_size == 4 && layout.value_size == 8 {
        Ok(())
    } else {
        Err(invalid("expected a map of targets with eight-byte values"))
    }
}

macro_rules! targets {
    ($($name:ident, $key:ident;)*) => {$(
        impl $name {
            /// The number and the ID of the program that were set, zero
            /// without a program. An empty place yields `NotFound`.
            ///
            /// # Errors
            ///
            /// Returns kernel errors.
            pub fn get(&self, $key: u32) -> io::Result<(u32, u32)> {
                // SAFETY: The layout was checked.
                let [number, program]: [u32; 2] = receive(|out| unsafe {
                    sys::lookup(self.0.as_fd(), &$key.to_ne_bytes(), out, 0)
                })?;
                Ok((number, program))
            }

            /// Remove a target.
            ///
            /// # Errors
            ///
            /// Returns kernel errors.
            pub fn clear(&self, $key: u32) -> io::Result<()> {
                // SAFETY: The layout was checked.
                unsafe { sys::delete(self.0.as_fd(), &$key.to_ne_bytes()) }
            }
        }
    )*};
}

/// Network interfaces to which XDP programs send packets: a `DeviceMap` or a
/// `DeviceHash`.
#[derive(Debug)]
pub struct DeviceMap(MapData);

impl_map!(DeviceMap, 0);

impl TryFrom<MapData> for DeviceMap {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        targets(&map, &[14, 25])?;
        Ok(Self(map))
    }
}

impl DeviceMap {
    /// Set an interface by its index. An `xdp/devmap` program sees each
    /// packet before it leaves there.
    ///
    /// # Errors
    ///
    /// Returns kernel errors, for example without such an interface.
    pub fn set(
        &self,
        key: u32,
        interface: NonZeroU32,
        program: Option<&ProgramFd>,
    ) -> io::Result<()> {
        let value = target(interface.get(), program);

        // SAFETY: The layout was checked, and the program stays open during
        // the call.
        unsafe { sys::update(self.0.as_fd(), &key.to_ne_bytes(), &value, 0) }
    }
}

/// CPUs to which XDP programs send packets.
#[derive(Debug)]
pub struct CpuMap(MapData);

impl_map!(CpuMap, 0);

impl TryFrom<MapData> for CpuMap {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        targets(&map, &[16])?;
        Ok(Self(map))
    }
}

impl CpuMap {
    /// Prepare a CPU with room for `queue` waiting packets. An `xdp/cpumap`
    /// program runs on each packet there.
    ///
    /// # Errors
    ///
    /// Returns kernel errors, for example for a CPU that this machine does
    /// not have.
    pub fn set(&self, cpu: u32, queue: NonZeroU32, program: Option<&ProgramFd>) -> io::Result<()> {
        let value = target(queue.get(), program);

        // SAFETY: The layout was checked, and the program stays open during
        // the call.
        unsafe { sys::update(self.0.as_fd(), &cpu.to_ne_bytes(), &value, 0) }
    }
}

targets! {
    DeviceMap, key;
    CpuMap, cpu;
}

/// Values attached to kernel objects. An open file names the object:
///
/// | Producer | Owner |
/// | --- | --- |
/// | `SocketStorage` | a socket |
/// | `InodeStorage` | any open file |
/// | `TaskStorage` | a pidfd: the main thread of its process, or the one thread of a pidfd opened with `PIDFD_THREAD` |
/// | `CgroupStorage` | a directory of the cgroup file system |
#[derive(Debug)]
pub struct Storage<V>(MapData, PhantomData<fn() -> V>);

impl_map!(Storage<V>, 0);

impl<V: Plain> TryFrom<MapData> for Storage<V> {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        let layout = map.0.layout;
        if !matches!(layout.kind, 24 | 28 | 29 | 32)
            || layout.key_size != 4
            || layout.value_size as usize != size_of::<V>()
        {
            return Err(invalid("expected a storage with matching value width"));
        }
        Ok(Self(map, PhantomData))
    }
}

impl<V: Plain> Storage<V> {
    /// Use another type of the same width, for example instead of the byte
    /// array of generated bindings.
    ///
    /// # Errors
    ///
    /// Rejects another width.
    pub fn typed<V2: Plain>(&self) -> io::Result<Storage<V2>> {
        self.0.clone().try_into()
    }

    /// Copy the owner's value. Without one this yields `NotFound`.
    ///
    /// # Errors
    ///
    /// Returns kernel errors.
    pub fn get(&self, owner: impl AsFd) -> io::Result<V> {
        let key = owner.as_fd().as_raw_fd().to_ne_bytes();

        // SAFETY: The key is an open descriptor, and the width was checked.
        receive(|out| unsafe { sys::lookup(self.0.as_fd(), &key, out, 0) })
    }

    /// Create or replace the owner's value.
    ///
    /// # Errors
    ///
    /// Returns kernel errors.
    pub fn set(&self, owner: impl AsFd, value: &V, mode: Update) -> io::Result<()> {
        let key = owner.as_fd().as_raw_fd().to_ne_bytes();

        // SAFETY: As for `get`.
        unsafe { sys::update(self.0.as_fd(), &key, value.as_bytes(), mode as u64) }
    }

    /// Remove the owner's value.
    ///
    /// # Errors
    ///
    /// Returns kernel errors, `NotFound` without a value.
    pub fn delete(&self, owner: impl AsFd) -> io::Result<()> {
        let key = owner.as_fd().as_raw_fd().to_ne_bytes();

        // SAFETY: As for `get`.
        unsafe { sys::delete(self.0.as_fd(), &key) }
    }
}
