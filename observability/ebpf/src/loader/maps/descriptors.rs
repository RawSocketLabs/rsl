//! Maps whose keys or values are open files of this process.

use std::io;
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd};

use super::{MapData, Update, impl_map, mismatch, receive};
use crate::Plain;
use crate::maps::Mismatch;
use crate::program::ProgramFd;
use crate::sys;
use crate::uapi::MapType;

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
        const DESCRIPTOR_KINDS: [u32; 7] = [
            MapType::CgroupArray.number(),
            MapType::ArrayOfMaps.number(),
            MapType::HashOfMaps.number(),
            MapType::SockMap.number(),
            MapType::XskMap.number(),
            MapType::SockHash.number(),
            MapType::ReusePortSockarray.number(),
        ];
        let layout = map.0.layout;
        let width = size_of::<K>();
        if !DESCRIPTOR_KINDS.contains(&layout.kind) {
            return Err(mismatch(Mismatch::Kind));
        }
        if width == 0 || layout.key_size as usize != width {
            return Err(mismatch(Mismatch::KeySize));
        }
        if !matches!(layout.value_size, 4 | 8) {
            return Err(mismatch(Mismatch::ValueSize));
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
    if !kinds.contains(&layout.kind) {
        return Err(mismatch(Mismatch::Kind));
    }
    if layout.key_size != 4 {
        return Err(mismatch(Mismatch::KeySize));
    }
    if layout.value_size != 8 {
        return Err(mismatch(Mismatch::ValueSize));
    }
    Ok(())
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
        targets(
            &map,
            &[MapType::DevMap.number(), MapType::DevMapHash.number()],
        )?;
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
        targets(&map, &[MapType::CpuMap.number()])?;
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
        const STORAGE_KINDS: [u32; 4] = [
            MapType::SkStorage.number(),
            MapType::InodeStorage.number(),
            MapType::TaskStorage.number(),
            MapType::CgrpStorage.number(),
        ];
        let layout = map.0.layout;
        if !STORAGE_KINDS.contains(&layout.kind) {
            return Err(mismatch(Mismatch::Kind));
        }
        if layout.key_size != 4 {
            return Err(mismatch(Mismatch::KeySize));
        }
        if layout.value_size as usize != size_of::<V>() {
            return Err(mismatch(Mismatch::ValueSize));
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
    /// Returns kernel errors, and refuses a value with a
    /// [`UserPage`](crate::UserPage), which needs [`Self::share`]. To find that
    /// out for a map that this loader did not create, a task storage needs
    /// `CAP_SYS_ADMIN`. In a user namespace, reuse such a map through
    /// [`Prepared::map_pin_path`](crate::image::Prepared::map_pin_path) and a
    /// [`Token`](crate::loader::Token).
    pub fn set(&self, owner: impl AsFd, value: &V, mode: Update) -> io::Result<()> {
        self.0.check_no_addresses()?;

        // SAFETY: The value has no address that Linux would follow.
        unsafe { self.share(owner, value, mode) }
    }

    /// Create or replace a value that has a [`UserPage`](crate::UserPage), and
    /// so let programs use that memory of this process.
    ///
    /// Linux refuses memory that crosses the end of a page. The memory is
    /// always that of the calling process, also if the owner is a thread of
    /// another one.
    ///
    /// ```no_run
    /// use std::ptr::NonNull;
    /// use std::sync::atomic::AtomicU64;
    ///
    /// use rsl_ebpf::loader::{Storage, Update};
    /// use rsl_ebpf::{Plain, UserPage};
    ///
    /// /// The program adds to `hits` while this process reads it.
    /// #[derive(Clone, Copy, Plain)]
    /// #[repr(C)]
    /// struct Counts {
    ///     hits: u64,
    /// }
    ///
    /// # fn share(
    /// #     storage: &Storage<UserPage<Counts>>,
    /// #     thread: &std::os::fd::OwnedFd,
    /// # ) -> std::io::Result<()> {
    /// static HITS: AtomicU64 = AtomicU64::new(0);
    ///
    /// let counts = UserPage::at(NonNull::from(&HITS).cast::<Counts>());
    ///
    /// // SAFETY: The memory is static, has the layout of `Counts`, and this
    /// // process uses only atomic operations on it.
    /// unsafe { storage.share(thread, &counts, Update::Any) }
    /// # }
    /// ```
    ///
    /// # Safety
    ///
    /// Each [`UserPage`](crate::UserPage) of the value must be zero or the
    /// address of a value of its type that this process can write and that is
    /// not freed or used for anything else as long as a program that uses the
    /// map can run. That is not over when the entry is replaced or deleted,
    /// since a program can have the address already, nor when the thread ends.
    /// A static or a mapping that is never removed is right.
    ///
    /// Programs can write to it at any time, so the process must use atomic or
    /// volatile operations and no references to its data.
    ///
    /// # Errors
    ///
    /// Returns kernel errors.
    pub unsafe fn share(&self, owner: impl AsFd, value: &V, mode: Update) -> io::Result<()> {
        let key = owner.as_fd().as_raw_fd().to_ne_bytes();

        // SAFETY: As for `get`, and the caller answers for the addresses.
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
