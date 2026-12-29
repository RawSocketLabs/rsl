//! Map operations with kernel-checked widths and command-specific ABIs.

use std::io;
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use btf::Btf;

use crate::Plain;
use crate::fields::Fields;
use crate::image::{fields_of, follows_addresses};
use crate::mapping::page_size;
use crate::maps::{Layout, Mismatch, RING_OVERWRITE, Spec};
use crate::program::ProgramFd;
use crate::sys::{self, invalid, types};
use crate::uapi::MapType;

use super::arena;

mod batch;
mod descriptors;
mod percpu;
mod queues;
pub use batch::{BatchError, Entries};
pub use descriptors::{CpuMap, Descriptors, DeviceMap, Storage};
pub use percpu::{PerCpuArray, PerCpuHashMap};
pub use queues::{BloomFilter, Queue};

/// Kinds with a key of any width and one plain value for each key: hash
/// maps, the prefix map and the deprecated storage of cgroups.
const KEYED: [u32; 5] = [
    MapType::Hash.number(),
    MapType::LruHash.number(),
    MapType::LpmTrie.number(),
    MapType::AttachedStorage.number(),
    MapType::ResizableHash.number(),
];

/// `BPF_MAP_TYPE_TASK_STORAGE`, the only kind that follows addresses.
pub(super) const TASK_STORAGE: u32 = MapType::TaskStorage.number();

/// Report an incompatible map layout while keeping `io::ErrorKind::InvalidInput`.
pub(super) fn mismatch(kind: Mismatch) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, kind)
}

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

    /// A `PerfArray` has put events into this map.
    filled: AtomicBool,

    /// Whether the values have memory of a process in them, once known.
    shares: OnceLock<bool>,

    /// What an arena needs until someone opens it.
    arena: arena::State,
}

/// Give a typed handle a method that returns its map.
macro_rules! impl_map {
    ($name:ident $(<$($generic:ident),+>)?, $field:tt) => {
        impl $(<$($generic),+>)? $name $(<$($generic),+>)? {
            /// The map itself, for example to pin it, to read its ID or to
            /// attach a program to it.
            #[must_use]
            pub fn map(&self) -> &MapData {
                &self.$field
            }
        }
    };
}
pub(super) use impl_map;

/// A shared, owned Linux map descriptor. Only hash, prefix and array maps
/// with one value for each key support the byte operations on this type.
#[derive(Clone, Debug)]
pub struct MapData(Arc<Handle>);

/// Open type information by its ID.
pub(super) fn types_by_id(id: NonZeroU32, token: Option<BorrowedFd<'_>>) -> io::Result<OwnedFd> {
    types::by_id(id, token).map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => io::Error::new(
            error.kind(),
            "reading the types of a map that another loader made needs CAP_SYS_ADMIN, \
             of the host or with a token that permits btf_get_fd_by_id",
        ),
        _ => error,
    })
}

impl MapData {
    /// Reserve this map for one set of events. Returns false if it has one.
    pub(super) fn claim(&self) -> bool {
        !self.0.filled.swap(true, Ordering::AcqRel)
    }

    /// What this descriptor knows if it is an arena.
    pub(super) fn arena(&self) -> &arena::State {
        &self.0.arena
    }

    /// Allow another set of events.
    pub(super) fn release(&self) {
        self.0.filled.store(false, Ordering::Release);
    }
}

impl AsFd for MapData {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.fd.as_fd()
    }
}

pub use crate::maps::Update;

fn widths(layout: Layout, key: usize, value: usize) -> io::Result<()> {
    if layout.kind != MapType::Array.number() && !KEYED.contains(&layout.kind) {
        return Err(mismatch(Mismatch::Kind));
    }
    if layout.key_size as usize != key {
        return Err(mismatch(Mismatch::KeySize));
    }
    if layout.value_size as usize != value {
        return Err(mismatch(Mismatch::ValueSize));
    }
    Ok(())
}

impl MapData {
    pub(crate) fn from_fd(fd: OwnedFd) -> io::Result<Self> {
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
            filled: AtomicBool::new(false),
            shares: OnceLock::new(),
            arena: arena::State::default(),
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

    /// Forbid all further changes by system calls. Programs can still write to
    /// the map unless it was created with `BPF_F_RDONLY_PROG`.
    ///
    /// # Errors
    ///
    /// Linux refuses while a process has the map in writable memory, and for a
    /// map with locks, timers or pointers. An already frozen map, such as each
    /// map of a signed program, is `ResourceBusy`.
    pub fn freeze(&self) -> io::Result<()> {
        sys::freeze(self.as_fd())
    }

    /// SHA-256 of the contents of an array, computed by Linux. Each value
    /// counts with its size rounded up to eight bytes. Needs Linux 6.18.
    ///
    /// # Errors
    ///
    /// Linux refuses all kinds but arrays, and from 7.0 also maps that are not
    /// [frozen](Self::freeze). Older kernels hash them, so success there does
    /// not mean that the contents stay the same. `Unsupported` means a kernel
    /// before 6.18.
    pub fn content_hash(&self) -> io::Result<[u8; 32]> {
        sys::map_hash(self.as_fd())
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
        if !KEYED.contains(&self.0.layout.kind) {
            return Err(mismatch(Mismatch::Kind));
        }
        if key.len() != self.0.layout.key_size as usize {
            return Err(mismatch(Mismatch::KeySize));
        }
        Ok(())
    }

    /// The key after this one. The caller has checked the kind and the width
    /// of the key.
    fn following<K: Plain>(&self, previous: Option<&K>) -> io::Result<Option<K>> {
        // SAFETY: Both keys have the width that the caller checked.
        let next = receive(|out| unsafe {
            sys::next_key(self.as_fd(), previous.map(Plain::as_bytes), out)
        });
        match next {
            Ok(key) => Ok(Some(key)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Remove an entry of a hash or prefix map.
    ///
    /// # Errors
    ///
    /// Rejects other kinds, incorrect widths and kernel errors.
    pub fn delete(&self, key: &[u8]) -> io::Result<()> {
        self.hash_key(key)?;

        // SAFETY: The hash's key width was checked above.
        unsafe { sys::delete(self.as_fd(), key) }
    }

    /// The caller has checked the kind and both widths.
    fn lookup_locked<V: Plain>(&self, key: &[u8]) -> io::Result<V> {
        // SAFETY: The caller has checked the widths, and none of its kinds
        // has a value for each CPU.
        receive(|out| unsafe { sys::lookup(self.as_fd(), key, out, LOCK) })
    }

    /// The caller has checked the kind and both widths.
    fn update_locked(&self, key: &[u8], value: &[u8], mode: Update) -> io::Result<()> {
        // SAFETY: As above.
        unsafe { sys::update(self.as_fd(), key, value, LOCK | mode as u64) }
    }

    /// Note whether Linux follows addresses in the values of a new map.
    pub(super) fn declared(&self, follows: bool) {
        let _ = self.0.shares.set(follows);
    }

    /// Refuse a value with addresses in it for a map that would follow them.
    fn check_no_addresses(&self) -> io::Result<()> {
        // No other kind of map can have them.
        if self.0.layout.kind != TASK_STORAGE {
            return Ok(());
        }
        if self.shares(None)? {
            return Err(invalid("the value has a `UserPage`, which needs `share`"));
        }
        Ok(())
    }

    /// Whether Linux follows addresses in the values. Asks only once.
    fn shares(&self, token: Option<BorrowedFd<'_>>) -> io::Result<bool> {
        if let Some(&shares) = self.0.shares.get() {
            return Ok(shares);
        }
        let shares = self.types(token)?.is_some_and(|(bytes, value)| {
            Btf::parse(&bytes).map_or(true, |types| follows_addresses(&types, value))
        });
        Ok(*self.0.shares.get_or_init(|| shares))
    }

    /// Ask now, while there is a token, for what an update needs to know.
    pub(super) fn learn(&self, token: BorrowedFd<'_>) {
        if self.0.layout.kind == TASK_STORAGE {
            // Without an answer, the update asks again and says what it lacks.
            let _ = self.shares(Some(token));
        }
    }

    /// Linux ID of the type information that the map was created with.
    pub(super) fn types_id(&self) -> io::Result<Option<NonZeroU32>> {
        let info = sys::info::<96>(self.as_fd(), 80)?.0;
        Ok(NonZeroU32::new(info.word(64)))
    }

    /// The type information of the map, and the ID of the value type in it.
    fn types(&self, token: Option<BorrowedFd<'_>>) -> io::Result<Option<(Vec<u8>, u32)>> {
        let info = sys::info::<96>(self.as_fd(), 80)?.0;
        let Some(id) = NonZeroU32::new(info.word(64)) else {
            return Ok(None);
        };
        let bytes = types::read(types_by_id(id, token)?.as_fd())?;
        Ok(Some((bytes, info.word(72))))
    }

    /// The timers, locks and other parts that Linux knows in the values.
    fn fields(&self, token: Option<BorrowedFd<'_>>) -> io::Result<Fields> {
        let Some((bytes, value)) = self.types(token)? else {
            return Ok(Fields::NONE);
        };
        let types = Btf::parse(&bytes).map_err(io::Error::other)?;
        Ok(fields_of(&types, value).unwrap_or_default())
    }

    /// Compare the timers and locks that Linux knows in this map.
    pub(super) fn check_fields(
        &self,
        expected: &Fields,
        token: Option<BorrowedFd<'_>>,
    ) -> io::Result<()> {
        let actual = match self.fields(token) {
            Ok(actual) => actual,

            // Reading types by their ID needs a capability that a loader of
            // ordinary maps can do without.
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied && expected.is_empty() =>
            {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if actual.matches(expected) {
            Ok(())
        } else {
            Err(io::Error::new(io::ErrorKind::InvalidData, Mismatch::Fields))
        }
    }

    fn array(&self, kind: u32, width: usize) -> io::Result<()> {
        let layout = self.0.layout;
        if layout.kind != kind {
            return Err(mismatch(Mismatch::Kind));
        }
        if layout.key_size != 4 {
            return Err(mismatch(Mismatch::KeySize));
        }
        if layout.value_size as usize != width {
            return Err(mismatch(Mismatch::ValueSize));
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

/// Open the map behind a pin so that this process cannot change it by mistake.
/// This also works with only the permission to read the pin.
///
/// # Errors
///
/// As for [`pinned_map`].
pub fn pinned_map_read_only(path: impl AsRef<Path>) -> io::Result<MapData> {
    MapData::from_fd(sys::pinned_map(path.as_ref(), sys::READ_ONLY)?)
}

/// Open the map behind a pin to change it without reading its entries. This
/// also works with only the permission to write to the pin.
///
/// # Errors
///
/// As for [`pinned_map`].
pub fn pinned_map_write_only(path: impl AsRef<Path>) -> io::Result<MapData> {
    MapData::from_fd(sys::pinned_map(path.as_ref(), sys::WRITE_ONLY)?)
}

/// Open a pinned map and require the requested typed ABI.
///
/// # Errors
///
/// Rejects missing pins and incompatible maps.
pub fn typed_pin<M: TryFrom<MapData, Error = io::Error>>(path: impl AsRef<Path>) -> io::Result<M> {
    pinned_map(path)?.try_into()
}

/// Get a value that a system call writes.
fn receive<V: Plain>(read: impl FnOnce(&mut [u8]) -> io::Result<()>) -> io::Result<V> {
    // SAFETY: Every bit pattern is a valid Plain value, also all zeros.
    let mut value: V = unsafe { std::mem::zeroed() };

    // SAFETY: All bytes of a Plain value are initialized, and stay a valid
    // value whatever is written. The slice covers exactly this value.
    let bytes =
        unsafe { std::slice::from_raw_parts_mut((&raw mut value).cast::<u8>(), size_of::<V>()) };
    read(bytes)?;
    Ok(value)
}

/// Keys and values in a hash map: ordinary, resizable or removing the oldest
/// entries. A missing key reports [`io::ErrorKind::NotFound`]. As with
/// arrays, choose modest widths for the returned stack-allocated values.
///
/// The types must be those of the producer. The loader can compare only
/// their widths.
///
/// ```no_run
/// use rsl_ebpf::loader::{HashMap, Object, Update, take};
///
/// fn block(object: &mut Object, address: [u8; 4]) -> Result<(), Box<dyn std::error::Error>> {
///     let blocked: HashMap<[u8; 4], u64> = take(object, "BLOCKED")?;
///     blocked.update(&address, &0, Update::Any)?;
///     Ok(())
/// }
/// ```
///
/// It also opens a prefix map with [`Prefix`](crate::maps::Prefix) keys, and
/// the deprecated storage of cgroups, whose key is the ID of a cgroup as a
/// `u64`. Linux creates and removes the entries of the latter.
#[derive(Debug)]
pub struct HashMap<K, V>(MapData, PhantomData<fn(K) -> V>);

impl_map!(HashMap<K, V>, 0);

impl<K: Plain, V: Plain> TryFrom<MapData> for HashMap<K, V> {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        let layout = map.spec().layout;
        if !KEYED.contains(&layout.kind) {
            return Err(mismatch(Mismatch::Kind));
        }
        if size_of::<K>() == 0 {
            return Err(mismatch(Mismatch::KeySize));
        }
        if size_of::<V>() == 0 {
            return Err(mismatch(Mismatch::ValueSize));
        }
        widths(layout, size_of::<K>(), size_of::<V>())?;
        Ok(Self(map, PhantomData))
    }
}

impl<K: Plain, V: Plain> HashMap<K, V> {
    /// Use other types of the same widths, for example instead of the byte
    /// arrays of generated bindings.
    ///
    /// # Errors
    ///
    /// Rejects other widths.
    pub fn typed<K2: Plain, V2: Plain>(&self) -> io::Result<HashMap<K2, V2>> {
        self.0.clone().try_into()
    }

    /// Copy one value.
    ///
    /// # Errors
    ///
    /// Returns missing-key and kernel lookup errors.
    pub fn get(&self, key: &K) -> io::Result<V> {
        receive(|out| self.0.lookup(key.as_bytes(), out))
    }

    /// Insert or replace according to the specified existence policy.
    ///
    /// # Errors
    ///
    /// Propagates Linux update errors including a violated policy.
    pub fn update(&self, key: &K, value: &V, mode: Update) -> io::Result<()> {
        self.0.update(key.as_bytes(), value.as_bytes(), mode)
    }

    /// [`Self::get`], while holding the [`SpinLock`](crate::SpinLock) of the
    /// value. So the value is never one that a program is about to change.
    ///
    /// # Errors
    ///
    /// Returns missing-key and kernel lookup errors, and `EINVAL` for a value
    /// without a lock.
    pub fn get_locked(&self, key: &K) -> io::Result<V> {
        self.0.lookup_locked(key.as_bytes())
    }

    /// Insert or replace a value while holding its
    /// [`SpinLock`](crate::SpinLock).
    ///
    /// A timer in the old value keeps running in an ordinary hash map, where
    /// [`update`](Self::update) would stop it. It stops in a
    /// [`ResizableHashMap`](crate::producer::maps::ResizableHashMap).
    ///
    /// # Errors
    ///
    /// Propagates Linux update errors, such as `EINVAL` for a value without a
    /// lock and for a map that removes its oldest entries.
    pub fn update_locked(&self, key: &K, value: &V) -> io::Result<()> {
        self.0
            .update_locked(key.as_bytes(), value.as_bytes(), Update::Any)
    }

    /// [`Self::update_locked`] for a key that exists, as with
    /// [`Update::Replace`]. A key that a program removed stays away.
    ///
    /// # Errors
    ///
    /// Returns a missing key and the errors of
    /// [`update_locked`](Self::update_locked).
    pub fn replace_locked(&self, key: &K, value: &V) -> io::Result<()> {
        let (key, value) = (key.as_bytes(), value.as_bytes());
        self.0.update_locked(key, value, Update::Replace)
    }

    /// Fetch a key, starting at `None`. Mutation can restart a walk.
    /// Collect keys before deleting or bound the number of iterations.
    ///
    /// # Errors
    ///
    /// Reports kernel failures other than the end of the walk.
    pub fn next_key(&self, previous: Option<&K>) -> io::Result<Option<K>> {
        self.0.following(previous)
    }

    /// Remove a key and its value.
    ///
    /// # Errors
    ///
    /// Returns a missing key or another kernel deletion error.
    pub fn delete(&self, key: &K) -> io::Result<()> {
        self.0.delete(key.as_bytes())
    }

    /// Remove a key and return its value in one step, so of several callers
    /// only one gets it. A program that found the value earlier in the same
    /// run can still write to it, and such a late write is lost. Needs Linux 5.14 or later. A prefix map
    /// does not support it.
    ///
    /// # Errors
    ///
    /// Returns a missing key or another kernel error.
    pub fn take(&self, key: &K) -> io::Result<V> {
        // SAFETY: Both widths were checked for this map.
        receive(|out| unsafe { sys::take(self.0.as_fd(), key.as_bytes(), out, 0) })
    }

    /// [`Self::take`], while holding the [`SpinLock`](crate::SpinLock) of the
    /// value during its copy. So the value is never one that a program is in
    /// the middle of changing.
    ///
    /// # Errors
    ///
    /// Returns a missing key or another kernel error, such as `EINVAL` for a
    /// value without a lock.
    pub fn take_locked(&self, key: &K) -> io::Result<V> {
        // SAFETY: Both widths were checked for this map.
        receive(|out| unsafe { sys::take(self.0.as_fd(), key.as_bytes(), out, LOCK) })
    }

    /// Copy every entry, many with each system call. Needs Linux 5.6 or
    /// later, and 5.13 for a prefix map.
    ///
    /// ```no_run
    /// # fn show(sent: rsl_ebpf::loader::HashMap<u32, u64>) -> std::io::Result<()> {
    /// for entry in sent.entries() {
    ///     let (process, bytes) = entry?;
    ///     println!("{process} sent {bytes} bytes");
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// An item is an error if Linux stops, and nothing follows it. That can be
    /// `Unsupported` for the deprecated storage of cgroups.
    ///
    /// Two kinds of maps promise less while a program adds or removes entries.
    /// A prefix map can repeat entries. A
    /// [`ResizableHashMap`](crate::producer::maps::ResizableHashMap) can repeat
    /// or skip any entry while it changes its size, which can go on for a
    /// moment after the last insertion. Both give `WouldBlock` if they change
    /// too fast, and the latter also if the next entry was removed.
    pub fn entries(&self) -> Entries<'_, K, V> {
        Entries::plain(&self.0, false)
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
    /// Errors are as for [`entries`](Self::entries), and a prefix map is
    /// `Unsupported`. For a `ResizableHashMap`, it starts again until the map is
    /// empty or it has removed as many entries as the map can hold. Such a map
    /// can give an entry twice while it changes its size.
    pub fn drain(&self) -> Entries<'_, K, V> {
        Entries::plain(&self.0, true)
    }

    /// Insert or replace several entries, in this order and with one system
    /// call. Needs Linux 5.6 or later, and 5.13 for a prefix map. The
    /// deprecated storage of cgroups is `Unsupported`.
    ///
    /// # Errors
    ///
    /// Stops at the first entry that Linux refuses. The error has the number
    /// of those before it, which stay in the map. A map with memory on demand
    /// can refuse one as `OutOfMemory` only because entries come too fast. Wait
    /// a moment, and go on with that entry.
    pub fn update_many(&self, entries: &[(K, V)]) -> Result<(), BatchError> {
        batch::update(&self.0, entries, false)
    }

    /// [`Self::update_many`], while holding the
    /// [`SpinLock`](crate::SpinLock) of each value that it replaces. Timers
    /// behave as for [`update_locked`](Self::update_locked).
    ///
    /// # Errors
    ///
    /// As for [`update_many`](Self::update_many) and
    /// [`update_locked`](Self::update_locked).
    pub fn update_many_locked(&self, entries: &[(K, V)]) -> Result<(), BatchError> {
        batch::update(&self.0, entries, true)
    }

    /// Remove several keys with one system call. The kinds and versions are as
    /// for [`update_many`](Self::update_many).
    ///
    /// # Errors
    ///
    /// Stops at the first key that is missing or that Linux refuses. The error
    /// has the number of those before it, which are gone.
    pub fn delete_many(&self, keys: &[K]) -> Result<(), BatchError> {
        batch::delete(&self.0, keys)
    }
}

/// A plain array of values. The type must be that of the producer. The loader
/// can compare only the width.
#[derive(Debug)]
pub struct Array<V>(MapData, PhantomData<fn() -> V>);

impl_map!(Array<V>, 0);

impl<V: Plain> TryFrom<MapData> for Array<V> {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        map.array(MapType::Array.number(), size_of::<V>())?;
        Ok(Self(map, PhantomData))
    }
}

impl<V: Plain> Array<V> {
    /// Use another type of the same width, for example instead of the byte
    /// array of generated bindings.
    ///
    /// # Errors
    ///
    /// Rejects another width.
    pub fn typed<V2: Plain>(&self) -> io::Result<Array<V2>> {
        self.0.clone().try_into()
    }

    /// Read one element, excluding kernel alignment padding.
    ///
    /// # Errors
    ///
    /// Returns index and kernel lookup errors.
    pub fn get(&self, index: u32) -> io::Result<V> {
        let key = self.0.index(index)?;
        receive(|out| self.0.lookup(&key, out))
    }

    /// [`Self::get`], while holding the [`SpinLock`](crate::SpinLock) of the
    /// value.
    ///
    /// # Errors
    ///
    /// Returns index and kernel lookup errors, and `EINVAL` for a value
    /// without a lock.
    pub fn get_locked(&self, index: u32) -> io::Result<V> {
        self.0.lookup_locked(&self.0.index(index)?)
    }

    /// Replace an element while holding its [`SpinLock`](crate::SpinLock).
    ///
    /// This stops a timer in the element, like [`set`](Self::set).
    ///
    /// # Errors
    ///
    /// Returns index and kernel update errors, and `EINVAL` for a value
    /// without a lock.
    pub fn set_locked(&self, index: u32, value: &V) -> io::Result<()> {
        self.0
            .update_locked(&self.0.index(index)?, value.as_bytes(), Update::Any)
    }

    /// Replace an element.
    ///
    /// # Errors
    ///
    /// Returns index and kernel update errors.
    pub fn set(&self, index: u32, value: &V) -> io::Result<()> {
        self.0
            .update(&self.0.index(index)?, value.as_bytes(), Update::Any)
    }

    /// Copy all elements, many with each system call. Needs Linux 5.6 or
    /// later. They can change during the copy.
    ///
    /// # Errors
    ///
    /// Returns kernel lookup errors.
    pub fn get_all(&self) -> io::Result<Vec<V>> {
        Entries::<u32, V>::plain(&self.0, false)
            .map(|entry| Ok(entry?.1))
            .collect()
    }

    /// Replace all elements with one system call. Needs Linux 5.6 or later.
    ///
    /// # Errors
    ///
    /// Returns kernel update errors, and rejects another number of elements.
    pub fn set_all(&self, values: &[V]) -> io::Result<()> {
        batch::check_length(&self.0, values.len())?;
        Ok(batch::update(&self.0, &batch::indexed(values), false)?)
    }

    /// [`Self::get_all`], while holding the [`SpinLock`](crate::SpinLock) of
    /// each value during its copy.
    ///
    /// # Errors
    ///
    /// Returns kernel lookup errors, and `EINVAL` for values without a lock.
    pub fn get_all_locked(&self) -> io::Result<Vec<V>> {
        Entries::<u32, V>::plain(&self.0, false)
            .locked()
            .map(|entry| Ok(entry?.1))
            .collect()
    }

    /// [`Self::set_all`], while holding the [`SpinLock`](crate::SpinLock) of
    /// each value that it replaces.
    ///
    /// # Errors
    ///
    /// As for [`set_all`](Self::set_all), and `EINVAL` for values without a
    /// lock.
    pub fn set_all_locked(&self, values: &[V]) -> io::Result<()> {
        batch::check_length(&self.0, values.len())?;
        Ok(batch::update(&self.0, &batch::indexed(values), true)?)
    }
}

/// A validated program array. Reads yield IDs, writes require live FDs.
#[derive(Debug)]
pub struct ProgramTable(MapData);

impl_map!(ProgramTable, 0);

impl TryFrom<MapData> for ProgramTable {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        map.array(MapType::ProgArray.number(), 4)?;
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

/// Copy a value while holding its lock (`BPF_F_LOCK`).
const LOCK: u64 = 4;

const MAX_CPUS: usize = 1 << 20;

/// A per-CPU array of 64-bit counters. Resolve the possible CPU set once.
/// The packed read buffer is shared by readers of this handle only.
pub struct PerCpuCounters {
    /// Checked array with u32 keys and u64 values.
    map: MapData,

    /// Include offline CPUs, which can retain values.
    cpus: Vec<u32>,

    /// Kernel-bounded storage. If sizing is unavailable, use only
    /// single-CPU lookups, which do not need variable-length buffers.
    packed: Option<Mutex<Box<[[u8; 8]]>>>,

    /// Skip subsequent rejected single-CPU requests on older kernels.
    /// A stale observation costs one redundant syscall and is harmless.
    packed_only: AtomicBool,
}

impl std::fmt::Debug for PerCpuCounters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PerCpuCounters")
            .field("map", &self.map)
            .field("cpus", &self.cpus)
            .field("packed", &self.packed.is_some())
            .finish_non_exhaustive()
    }
}

// Linux rejects a sched_getaffinity mask shorter than nr_cpu_ids bits.
// Count the supplied capacity, never the set bits, the allowed CPUs,
// or the entries in a userspace file. The possible CPU set is boot-fixed.
fn slot_bound(mut query: impl FnMut(&mut [u64]) -> io::Result<usize>) -> Option<usize> {
    let mut words = vec![0u64; 1];
    loop {
        let bytes = std::mem::size_of_val(words.as_slice());
        match query(&mut words) {
            Ok(written) if (1..=bytes).contains(&written) => return Some(bytes * 8),
            Err(e) if e.raw_os_error() == Some(libc::EINVAL) && bytes * 8 < MAX_CPUS => {
                words.resize(words.len() * 2, 0);
            }
            _ => return None,
        }
    }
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
        if last as usize >= MAX_CPUS
            || first > last
            || cpus.last().is_some_and(|&prev| prev >= first)
        {
            return Err(invalid("invalid possible CPU set"));
        }
        cpus.extend(first..=last);
    }
    Ok(cpus)
}

/// CPUs that this machine can have, including those that are offline now.
pub(super) fn cpus() -> io::Result<Vec<u32>> {
    possible_cpus(&std::fs::read_to_string(
        "/sys/devices/system/cpu/possible",
    )?)
}

/// Entries of a map with one entry for each CPU number.
pub(super) fn cpu_slots() -> io::Result<u32> {
    Ok(cpus()?.last().map_or(1, |&last| last + 1))
}

/// Give a ring the size of a page if it asks for less. Linux refuses anything
/// smaller, and not every processor has pages of 4096 bytes.
pub(super) fn with_whole_page(mut layout: Layout) -> io::Result<Layout> {
    let ring = [MapType::RingBuf, MapType::UserRingBuf]
        .map(MapType::number)
        .contains(&layout.kind);
    if ring && layout.max_entries.is_power_of_two() {
        let page = u32::try_from(page_size()?).map_err(io::Error::other)?;
        layout.max_entries = layout.max_entries.max(page);
    }
    Ok(layout)
}

impl_map!(PerCpuCounters, map);

impl TryFrom<MapData> for PerCpuCounters {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        map.array(MapType::PerCpuArray.number(), 8)?;
        let cpus = cpus()?;
        let packed = if let Some(slots) = slot_bound(sys::affinity) {
            if cpus.last().is_some_and(|&cpu| cpu as usize >= slots) {
                return Err(invalid("CPU list exceeds kernel mask"));
            }
            Some(Mutex::new(vec![[0; 8]; slots].into_boxed_slice()))
        } else {
            None
        };
        Ok(Self {
            map,
            cpus,
            packed,
            packed_only: AtomicBool::new(false),
        })
    }
}

impl PerCpuCounters {
    /// Use the map as an array of another type with eight bytes, for example
    /// to set values. Generated bindings return this type for every per-CPU
    /// array with values of eight bytes.
    ///
    /// # Errors
    ///
    /// Rejects another width.
    pub fn typed<V: Plain>(&self) -> io::Result<PerCpuArray<V>> {
        self.map.clone().try_into()
    }

    /// Sorted possible CPU IDs, including offline processors.
    #[must_use]
    pub fn cpus(&self) -> &[u32] {
        &self.cpus
    }

    // The kernel packs one u64 per possible CPU, in ascending ID order.
    // The untouched tail of this dedicated, zero-initialized buffer
    // remains zero. Do not repurpose it for other maps or value widths.
    fn snapshot<T>(&self, key: [u8; 4], read: impl FnOnce(&[[u8; 8]]) -> T) -> io::Result<T> {
        let mut slots = self
            .packed
            .as_ref()
            .ok_or_else(|| io::Error::other("kernel CPU bound unavailable"))?
            .lock()
            .map_err(|_| io::Error::other("counter buffer poisoned"))?;

        // SAFETY: TryFrom checked this exact descriptor for a per-CPU
        // array with 4-byte keys and 8-byte values. slot_bound guarantees
        // room for at least nr_cpu_ids, hence for all possible CPUs.
        unsafe { sys::lookup(self.map.as_fd(), &key, slots.as_flattened_mut(), 0) }?;
        Ok(read(&slots))
    }

    /// Fill one value per possible CPU in [`Self::cpus`] order.
    /// Reuse a caller-owned slice to sample repeatedly without allocating.
    /// The values can change while Linux copies them.
    ///
    /// # Errors
    ///
    /// Rejects the wrong slot count, an invalid index or a failed lookup.
    /// Discard the output on error, as a partial read may have occurred.
    pub fn read(&self, index: u32, values: &mut [u64]) -> io::Result<()> {
        if values.len() != self.cpus.len() {
            return Err(invalid("expected one counter per possible CPU"));
        }
        if self.packed.is_some() {
            return self.snapshot(self.map.index(index)?, |slots| {
                for (value, &bytes) in values.iter_mut().zip(slots) {
                    *value = u64::from_ne_bytes(bytes);
                }
            });
        }
        for (value, &cpu) in values.iter_mut().zip(&self.cpus) {
            *value = self.get(index, cpu)?;
        }
        Ok(())
    }

    /// Read one possible CPU. On kernels rejecting `BPF_F_CPU` with
    /// `EINVAL`, read all slots and select the CPU's position in [`Self::cpus`].
    /// This handle remembers a successful fallback for subsequent reads.
    ///
    /// # Errors
    ///
    /// Returns index, CPU selection or kernel lookup errors.
    pub fn get(&self, index: u32, cpu: u32) -> io::Result<u64> {
        let key = self.map.index(index)?;
        let ordinal = self
            .cpus
            .binary_search(&cpu)
            .map_err(|_| invalid("not a possible CPU"))?;
        let packed_value = || self.snapshot(key, |slots| u64::from_ne_bytes(slots[ordinal]));
        if self.packed_only.load(Ordering::Relaxed) {
            return packed_value();
        }
        let mut value = [0; 8];
        let flags = (u64::from(cpu) << 32) | 8;

        // SAFETY: BPF_F_CPU selects exactly one 8-byte value on this
        // validated per-CPU array. Unsupported flags fail the syscall.
        let result = unsafe { sys::lookup(self.map.as_fd(), &key, &mut value, flags) };
        match result {
            Ok(()) => Ok(u64::from_ne_bytes(value)),
            Err(error) if self.packed.is_some() && error.raw_os_error() == Some(libc::EINVAL) => {
                let value = packed_value()?;
                self.packed_only.store(true, Ordering::Relaxed);
                Ok(value)
            }
            Err(error) => Err(error),
        }
    }
}

/// Sum all possible CPUs, saturating on overflow. Samples can differ in time.
/// Uses one packed lookup when the kernel provided a safe capacity bound,
/// otherwise one explicitly flagged lookup for each possible CPU.
///
/// # Errors
///
/// Returns the first lookup error, including lack of `BPF_F_CPU` when
/// the kernel did not permit sizing a packed lookup.
pub fn counter(array: &PerCpuCounters, index: u32) -> io::Result<u64> {
    if array.packed.is_some() {
        return array.snapshot(array.map.index(index)?, |slots| {
            crate::counters::total(slots.iter().copied().map(u64::from_ne_bytes))
        });
    }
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
    if layout.kind != MapType::RingBuf.number() {
        return Err(mismatch(Mismatch::Kind));
    }
    if layout.flags & RING_OVERWRITE != 0 {
        return Err(mismatch(Mismatch::Flags));
    }
    if layout.key_size != 0 {
        return Err(mismatch(Mismatch::KeySize));
    }
    if layout.value_size != 0 {
        return Err(mismatch(Mismatch::ValueSize));
    }
    Ok(())
}

/// A non-overwriting ring descriptor. Readiness checks never map a reader.
#[derive(Debug)]
pub struct RingMap(MapData);

impl_map!(RingMap, 0);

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

    /// Bytes in the data area, at least one page.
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

/// The descriptor of a ring that the host writes and a program reads.
#[derive(Debug)]
pub struct UserRingMap(MapData);

impl_map!(UserRingMap, 0);

impl TryFrom<MapData> for UserRingMap {
    type Error = io::Error;

    fn try_from(map: MapData) -> io::Result<Self> {
        let layout = map.0.layout;
        if layout.kind != MapType::UserRingBuf.number() {
            return Err(mismatch(Mismatch::Kind));
        }
        if layout.key_size != 0 {
            return Err(mismatch(Mismatch::KeySize));
        }
        if layout.value_size != 0 {
            return Err(mismatch(Mismatch::ValueSize));
        }
        Ok(Self(map))
    }
}

impl AsFd for UserRingMap {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl UserRingMap {
    /// Bytes in the data area, at least one page.
    #[must_use]
    pub fn capacity(&self) -> u32 {
        self.0.spec().layout.max_entries
    }

    /// Map a writer that may outlive this descriptor.
    ///
    /// # Safety
    ///
    /// The caller must exclude other writers, including through pins and
    /// duplicate descriptors, until the writer is dropped.
    ///
    /// # Errors
    ///
    /// Returns mapping, geometry or cursor alignment errors.
    pub unsafe fn writer(&self) -> io::Result<crate::ring::Writer> {
        // SAFETY: This FD passed the type check. The kernel reads only
        // committed records. The caller guarantees a single writer.
        unsafe { crate::ring::Writer::map(self, self.capacity()) }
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
    fn affinity_capacity_is_independent_of_the_number_of_allowed_cpus() {
        let mut sizes = Vec::new();
        let bound = slot_bound(|words| {
            sizes.push(words.len());
            if words.len() < 4 {
                return Err(io::Error::from_raw_os_error(libc::EINVAL));
            }
            words[0] = 1;
            Ok(24)
        });
        assert_eq!(sizes, [1, 2, 4]);
        assert_eq!(bound, Some(256));
    }

    #[test]
    fn invalid_or_unavailable_affinity_never_enables_a_packed_lookup() {
        assert_eq!(slot_bound(|_| Ok(0)), None);
        assert_eq!(slot_bound(|_| Ok(9)), None);
        let mut attempts = 0;
        assert_eq!(
            slot_bound(|_| {
                attempts += 1;
                Err(io::Error::from_raw_os_error(libc::EPERM))
            }),
            None
        );
        assert_eq!(attempts, 1);
        let mut final_size = 0;
        assert_eq!(
            slot_bound(|words| {
                final_size = words.len() * u64::BITS as usize;
                Err(io::Error::from_raw_os_error(libc::EINVAL))
            }),
            None
        );
        assert_eq!(final_size, MAX_CPUS);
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
        for kind in [1, 9, 11, 19, 35] {
            assert!(widths(Layout { kind, ..layout }, 4, 8).is_ok());
        }
        for kind in (3..=34).filter(|kind| !matches!(kind, 9 | 11 | 19)) {
            assert!(widths(Layout { kind, ..layout }, 4, 8).is_err());
        }
        assert!(widths(layout, 3, 8).is_err());
        assert!(widths(layout, 4, 9).is_err());
    }

    #[test]
    fn a_ring_has_at_least_one_page() {
        let page = u32::try_from(page_size().unwrap()).unwrap();
        let sized = |kind: MapType, max_entries| {
            let layout = Layout {
                kind: kind.number(),
                key_size: 0,
                value_size: 0,
                max_entries,
                flags: 0,
            };
            with_whole_page(layout).unwrap().max_entries
        };
        for kind in [MapType::RingBuf, MapType::UserRingBuf] {
            assert_eq!(sized(kind, page / 2), page);
            assert_eq!(sized(kind, page), page);
            assert_eq!(sized(kind, page * 2), page * 2);

            // Linux explains what is wrong with these.
            assert_eq!(sized(kind, 0), 0);
            assert_eq!(sized(kind, 100), 100);
        }
        assert_eq!(sized(MapType::Array, 1), 1);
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
