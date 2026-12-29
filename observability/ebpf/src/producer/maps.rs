//! The maps that a program can declare. Their methods are in the modules
//! below, which need the kernel's helpers.

use core::marker::PhantomData;

use crate::Plain;
use crate::arena::LIMIT;
use crate::fields::Fields;
use crate::maps::{Prefix, RING_OVERWRITE, record};

#[cfg(any(target_arch = "bpf", doc))]
pub(super) mod access;
#[cfg(any(target_arch = "bpf", doc))]
mod arena;
#[cfg(any(target_arch = "bpf", doc))]
mod buffers;
#[cfg(any(target_arch = "bpf", doc))]
mod redirect;
#[cfg(any(target_arch = "bpf", doc))]
mod sockets;
#[cfg(any(target_arch = "bpf", doc))]
mod storage;
#[cfg(any(target_arch = "bpf", doc))]
mod tables;
#[cfg(any(target_arch = "bpf", doc))]
pub use access::{Slot, Split};
#[cfg(any(target_arch = "bpf", doc))]
pub use buffers::{Packet, Reserved};
#[cfg(any(target_arch = "bpf", doc))]
pub use sockets::Passes;
#[cfg(any(target_arch = "bpf", doc))]
pub use storage::SocketOwner;

/// Five native words, which every loader for the `maps` section knows.
#[derive(Clone, Copy)]
#[repr(C)]
struct Declaration {
    /// Linux map type number.
    kind: u32,

    /// Key bytes.
    key: u32,

    /// Value bytes per slot.
    value: u32,

    /// Maximum entries or ring capacity in bytes.
    entries: u32,

    /// Linux creation flags.
    flags: u32,
}

impl Declaration {
    const fn new(kind: u32, key: u32, value: u32, entries: u32, flags: u32) -> Self {
        Self {
            kind,
            key,
            value,
            entries,
            flags,
        }
    }
}

/// The longer form of a declaration, see [`record`].
#[derive(Clone, Copy)]
#[repr(C)]
struct Extended {
    /// The words of the plain form.
    plain: Declaration,

    /// Tells the two forms apart.
    mark: u32,

    /// Parameter of the kind.
    extra: u32,

    /// High half of the parameter. No kind here needs it.
    extra_high: u32,

    /// How the loader describes key and value to Linux.
    types: u32,
}

impl Extended {
    const fn new(plain: Declaration, extra: u32, types: u32) -> Self {
        Self {
            plain,
            mark: record::MARK,
            extra,
            extra_high: 0,
            types,
        }
    }
}

/// Nonzero size of a type as a Linux u32.
const fn width<T>() -> u32 {
    let size = size_of::<T>();
    assert!(size > 0 && size <= u32::MAX as usize);

    // The bounds above also apply during constant evaluation.
    #[allow(clippy::cast_possible_truncation)]
    let width = size as u32;
    width
}

/// Width of data which the kernel aligns to eight bytes.
const fn aligned<T: Plain>() -> u32 {
    assert!(
        T::FIELDS.is_empty(),
        "only the value of a map can contain a part that belongs to Linux, such as a timer"
    );
    assert!(align_of::<T>() <= 8);
    width::<T>()
}

/// [`aligned`] for the value of a map of this kind.
const fn value<T: Plain>(kind: u32) -> u32 {
    assert!(
        T::FIELDS.locked(),
        "a list or a tree needs a `SpinLock` in the same struct"
    );
    assert!(
        T::FIELDS.fit(kind),
        "this kind of map does not support a part of its value, such as a timer, lock, list or pointer"
    );
    assert!(align_of::<T>() <= 8);
    width::<T>()
}

/// Allocate each entry when it is needed (`BPF_F_NO_PREALLOC`).
const ON_DEMAND: u32 = 1;

macro_rules! keyed {
    ($($(#[$doc:meta])* $name:ident = $kind:literal, $flags:expr;)*) => {$(
        $(#[$doc])*
        #[repr(transparent)]
        pub struct $name<K, V>(Declaration, PhantomData<fn() -> (K, V)>);

        impl<K: Plain, V: Plain> $name<K, V> {
            /// Declare a map holding up to `entries` keys.
            ///
            /// # Panics
            ///
            /// Keys and values must have a nonzero width representable as a
            /// Linux u32 and need at most the eight-byte alignment that the
            /// kernel gives them. The entry count must be nonzero.
            #[must_use]
            pub const fn new(entries: u32) -> Self {
                assert!(entries != 0);
                Self(
                    Declaration::new($kind, aligned::<K>(), value::<V>($kind), entries, $flags),
                    PhantomData,
                )
            }
        }
    )*};
}

keyed! {
    /// Kernel hash map from `K` to `V`, for state kept between events. Linux
    /// allocates all entries when it creates the map.
    ///
    /// Export one with [`map`](super::map). Any [`Plain`] type can be a key
    /// or a value. Keep both small enough for the verifier's 512-byte stack.
    HashMap = 1, 0;

    /// Hash map that makes room for a new key by removing one that was not
    /// used for a while. It can remove a key before the map is full.
    LruHashMap = 9, 0;

    /// Hash map that takes memory only for the keys it holds, and grows its
    /// table with them up to the limit. Needs Linux 7.2 or later.
    ResizableHashMap = 35, ON_DEMAND;

    /// Hash map with a separate value for each CPU. Programs on different
    /// CPUs do not wait for each other, and the host adds the values up.
    PerCpuHashMap = 5, 0;

    /// [`PerCpuHashMap`] that removes keys as [`LruHashMap`] does.
    LruPerCpuHashMap = 10, 0;
}

/// Map from address prefixes to `V`. A lookup finds the longest prefix that
/// matches, as a routing table does.
///
/// `N` is the number of bytes in a complete address: 4 for IPv4 and 16 for
/// IPv6. Linux stores the value directly behind the address, so `N` must be a
/// multiple of the alignment of `V`. For IPv4 with a `u64`, use `N = 8`, put
/// the address in the first four bytes and leave the others zero:
///
/// ```ignore
/// #[map]
/// static ROUTES: PrefixMap<8, u64> = PrefixMap::new(1024);
///
/// ROUTES.get(&Prefix::address([10, 1, 2, 3, 0, 0, 0, 0]))
/// ```
#[repr(transparent)]
pub struct PrefixMap<const N: usize, V>(Declaration, PhantomData<fn() -> V>);

impl<const N: usize, V: Plain> PrefixMap<N, V> {
    /// Declare a map holding up to `entries` prefixes.
    ///
    /// # Panics
    ///
    /// The address has 1 to 256 bytes, a multiple of the alignment of the
    /// value. The entry count and the width of the value must be nonzero.
    #[must_use]
    pub const fn new(entries: u32) -> Self {
        assert!(entries != 0 && N != 0 && N <= 256);
        assert!(
            N % align_of::<V>() == 0,
            "the value would not be aligned behind an address of this size"
        );
        let key = width::<Prefix<N>>();
        Self(
            Declaration::new(11, key, value::<V>(11), entries, ON_DEMAND),
            PhantomData,
        )
    }
}

macro_rules! indexed {
    ($($(#[$doc:meta])* $name:ident = $kind:literal;)*) => {$(
        $(#[$doc])*
        #[repr(transparent)]
        pub struct $name<V>(Declaration, PhantomData<fn() -> V>);

        impl<V: Plain> $name<V> {
            /// Declare a value for each index below `entries`, zero at first.
            ///
            /// # Panics
            ///
            /// The value must have a nonzero width and need at most the
            /// eight-byte alignment that the kernel gives it. The entry count
            /// must be nonzero.
            #[must_use]
            pub const fn new(entries: u32) -> Self {
                assert!(entries != 0);
                Self(
                    Declaration::new($kind, 4, value::<V>($kind), entries, 0),
                    PhantomData,
                )
            }
        }
    )*};
}

indexed! {
    /// Array of values. Every index below its length has one from the start,
    /// and none can be removed.
    Array = 2;

    /// Array with a separate value for each CPU. [`Counters`] is the form for
    /// plain counting. With a single entry it is also a scratch area for
    /// values that do not fit on the program's stack.
    PerCpuArray = 6;
}

/// Per-CPU array of 64-bit counters, read-only from userspace.
#[repr(transparent)]
pub struct Counters(Declaration);

impl Counters {
    /// Declare one counter per possible CPU at each index.
    ///
    /// # Panics
    ///
    /// The number of entries must be nonzero.
    #[must_use]
    pub const fn new(entries: u32) -> Self {
        assert!(entries != 0);
        Self(Declaration::new(6, 4, 8, entries, 1 << 3))
    }
}

/// Linux stack trace map with a fixed maximum number of frames per key.
/// The host can read either format through `loader::StackTraces`.
/// The kernel limits depth using `kernel.perf_event_max_stack`.
#[repr(transparent)]
pub struct StackTrace<const DEPTH: usize>(Declaration);

impl<const DEPTH: usize> StackTrace<DEPTH> {
    /// Declare space for `entries` distinct call chains. Prefer powers
    /// of two. Collisions can still cause capture to return an error.
    ///
    /// # Panics
    ///
    /// Rejects zero depth, a value wider than u32 bytes, zero capacity
    /// and capacity above 2³¹.
    #[must_use]
    pub const fn new(entries: u32, format: crate::stack::Format) -> Self {
        assert!(entries != 0 && entries <= 1 << 31);
        assert!(DEPTH != 0 && DEPTH <= u32::MAX as usize / format.width());

        // The checked bound guarantees a Linux u32 value width.
        #[allow(clippy::cast_possible_truncation)]
        Self(Declaration::new(
            7,
            4,
            (DEPTH * format.width()) as u32,
            entries,
            format.flags(),
        ))
    }
}

macro_rules! lines {
    ($($(#[$doc:meta])* $name:ident = $kind:literal;)*) => {$(
        $(#[$doc])*
        #[repr(transparent)]
        pub struct $name<T>(Declaration, PhantomData<fn() -> T>);

        impl<T: Plain> $name<T> {
            /// Declare room for `entries` values.
            ///
            /// # Panics
            ///
            /// The entry count and the width of the value must be nonzero.
            #[must_use]
            pub const fn new(entries: u32) -> Self {
                assert!(entries != 0);
                Self(Declaration::new($kind, 0, aligned::<T>(), entries, 0), PhantomData)
            }
        }
    )*};
}

lines! {
    /// Values that leave in the order they came.
    Queue = 22;

    /// Values of which the newest leaves first.
    Stack = 23;
}

/// A set that can tell for certain that a value was never added. It can be
/// wrong about a value being present, but uses far less memory than a hash
/// map. Nothing can be removed.
#[repr(transparent)]
pub struct BloomFilter<T>(Extended, PhantomData<fn() -> T>);

impl<T: Plain> BloomFilter<T> {
    /// Declare a filter that is precise enough for `entries` values, with 1
    /// to 15 hash functions. More functions make wrong answers rarer and
    /// each call slower. Five is the usual choice.
    ///
    /// # Panics
    ///
    /// The entry count and the width of the value must be nonzero.
    #[must_use]
    pub const fn new(entries: u32, hashes: u32) -> Self {
        assert!(entries != 0);
        assert!(hashes != 0 && hashes < 16);
        let plain = Declaration::new(30, 0, aligned::<T>(), entries, 0);
        Self(Extended::new(plain, hashes, 0), PhantomData)
    }
}

/// Kernel ring carrying events of type `T` to a single userspace consumer.
/// A full ring drops new events. One made with [`overwriting`](Self::overwriting)
/// drops the oldest instead.
///
/// Export one with [`map`](super::map). Use one event type per ring. For several kinds
/// of event use a struct with a tag field, or one ring each. A `Ring<[u8]>`
/// takes events of different sizes.
#[repr(transparent)]
pub struct Ring<T: ?Sized>(Declaration, PhantomData<fn() -> *const T>);

/// What a [`Ring`] or a [`UserRing`] can carry: a [`Plain`] type, or `[u8]` for events of
/// different sizes.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot cross between the kernel and the host",
    label = "this type is not `Plain`",
    note = "use integers, arrays of them, or a `#[repr(C)]` struct with `#[derive(Clone, Copy, Plain)]`",
    note = "the size of a `Text` is a multiple of eight, up to 128",
    note = "use `[u8]` for events of different sizes"
)]
pub trait Event {
    /// Room that the smallest event takes, without its header.
    #[doc(hidden)]
    const ROOM: u32;
}

impl<T: Plain> Event for T {
    const ROOM: u32 = aligned::<T>();
}

impl Event for [u8] {
    const ROOM: u32 = 8;
}

impl<T: Event + ?Sized> Ring<T> {
    /// Declare a power-of-two capacity in bytes. The loader raises it to one
    /// page of the machine, which has 4096 to 65536 bytes, if it is smaller.
    /// Each event also occupies an eight-byte header, and the kernel always
    /// keeps part of the ring free.
    ///
    /// # Panics
    ///
    /// The capacity must be a power of two with room for one event, and the
    /// event must have a nonzero size.
    #[must_use]
    pub const fn new(bytes: u32) -> Self {
        Self::with(bytes, 0)
    }

    /// As [`Self::new`], but a new event takes the place of the oldest ones
    /// when the ring is full. The host reads what is left with
    /// `Object::recent`, for example to see what led to a failure. Needs
    /// Linux 6.19.
    ///
    /// An event is still lost if a program on another CPU has not finished
    /// one that is a whole ring older.
    ///
    /// # Panics
    ///
    /// As for [`Self::new`].
    #[must_use]
    pub const fn overwriting(bytes: u32) -> Self {
        Self::with(bytes, RING_OVERWRITE)
    }

    const fn with(bytes: u32, flags: u32) -> Self {
        assert!(bytes.is_power_of_two());

        // Linux rounds each record up to eight bytes, header included, and
        // refuses one that would fill the ring completely.
        assert!(T::ROOM <= bytes.saturating_sub(16));
        Self(Declaration::new(27, 0, 0, bytes, flags), PhantomData)
    }
}

/// Records of type `T` that the host sends to a program, which reads them with
/// [`receive`](Self::receive). This is the other direction of a [`Ring`]. A
/// `UserRing<[u8]>` takes records of different sizes. Needs Linux 6.1.
#[repr(transparent)]
pub struct UserRing<T: ?Sized>(Declaration, PhantomData<fn() -> *const T>);

impl<T: Event + ?Sized> UserRing<T> {
    /// Declare a power-of-two capacity in bytes. The loader raises it to one
    /// page of the machine, which has 4096 to 65536 bytes, if it is smaller.
    /// Each record also occupies an eight-byte header.
    ///
    /// # Panics
    ///
    /// The capacity must be a power of two with room for one record, and the
    /// record must have a nonzero size.
    #[must_use]
    pub const fn new(bytes: u32) -> Self {
        assert!(bytes.is_power_of_two());
        assert!(T::ROOM <= bytes.saturating_sub(8));
        Self(Declaration::new(31, 0, 0, bytes, 0), PhantomData)
    }
}

/// Memory that programs share with each other and with the host, which reads
/// and writes it without a system call. A `T` is at its start, the rest gets
/// memory when a program asks for it. [`ArenaPtr`](crate::ArenaPtr) is a
/// pointer to a place inside. Needs Linux 6.9.
///
/// ```ignore
/// #[map]
/// static HEAP: Arena<Root> = Arena::new(1024);
///
/// let node: ArenaPtr<Node> = HEAP.allocate_pages(1)?;
/// let place = HEAP.slot(node)?.parts();
/// place.value.set(7);
/// HEAP.root().parts().first.set(node);
/// ```
///
/// A program can use one arena. Linux allows it only where its compiler for
/// BPF programs supports arenas, as on x86-64, arm64, s390x, `PowerPC` and
/// `LoongArch`. On riscv64 the processor needs the extension `Zacas`. `LoongArch`
/// needs `SCQ`, and refuses atomic changes in an arena by a program.
#[repr(transparent)]
pub struct Arena<T>(Extended, PhantomData<fn() -> T>);

/// `BPF_F_MMAPABLE`, which every arena needs.
const MMAPABLE: u32 = 1 << 10;

impl<T> Arena<T> {
    /// Add Linux creation flags. Linux checks which ones an arena accepts.
    ///
    /// # Panics
    ///
    /// Panics, at compile time for a static, on two flags that this type
    /// cannot work with. `BPF_F_SEGV_ON_FAULT` keeps the loader from giving
    /// the root memory. `BPF_F_NO_USER_CONV` makes the pointers of programs
    /// useless to the host.
    #[must_use]
    pub const fn with_flags(mut self, flags: u32) -> Self {
        assert!(
            flags & (1 << 17 | 1 << 18) == 0,
            "an arena with a root cannot have BPF_F_SEGV_ON_FAULT or BPF_F_NO_USER_CONV"
        );
        self.0.plain.flags |= flags;
        self
    }
}

impl<T: Plain> Arena<T> {
    /// Declare an arena of up to `pages` pages of the processor, 4096 bytes
    /// each on x86-64. They take memory only once they are in use.
    ///
    /// # Panics
    ///
    /// The value at the start must have a nonzero size and fit, and must not
    /// have a timer or another part that belongs to Linux. The arena can have
    /// 4 GiB less 64 KiB.
    #[must_use]
    pub const fn new(pages: u32) -> Self {
        // Larger pages than these only leave more room.
        const PAGE: u64 = 4096;

        assert!(pages != 0 && pages as u64 * PAGE <= LIMIT);
        let root = aligned::<T>();
        assert!(root as u64 <= pages as u64 * PAGE);

        // The loader replaces the size of the root by an address.
        let plain = Declaration::new(33, 0, 0, pages, MMAPABLE);
        Self(Extended::new(plain, root, 0), PhantomData)
    }
}

macro_rules! tables {
    ($($(#[$doc:meta])* $name:ident = $kind:literal, $value:literal;)*) => {$(
        $(#[$doc])*
        #[repr(transparent)]
        pub struct $name(Declaration);

        impl $name {
            /// Declare `entries` places, empty until something fills them.
            ///
            /// # Panics
            ///
            /// The entry count must be nonzero.
            #[must_use]
            pub const fn new(entries: u32) -> Self {
                assert!(entries != 0);
                Self(Declaration::new($kind, 4, $value, entries, 0))
            }
        }
    )*};
}

tables! {
    /// Programs that another one can continue with. The host puts them in.
    /// All of them must be of the same type and use the same context.
    ProgramTable = 3, 4;

    /// Cgroups that the host put in, to ask whether a thread or a packet
    /// belongs to one.
    Cgroups = 8, 4;

    /// Network interfaces by number, as targets for [`Xdp`] packets. The host
    /// can give each one a program, which runs before the packet leaves.
    ///
    /// [`Xdp`]: super::context::Xdp
    DeviceMap = 14, 8;

    /// [`DeviceMap`] whose numbers need not be close together, so that an
    /// interface can have its own index as the key.
    DeviceHash = 25, 8;

    /// CPUs that take over the work for a packet. The number is the CPU. The
    /// host sets the length of each queue and can give it a program, which
    /// runs on that CPU before the normal network processing.
    CpuMap = 16, 8;

    /// `AF_XDP` sockets by number, which receive packets without the normal
    /// network processing.
    XdpSockets = 17, 4;

    /// Sockets by number, to pass data from one to another inside the kernel.
    /// A socket that joins a map runs the programs attached to that map.
    SocketMap = 15, 8;

    /// Sockets that share a port, for a [`ReusePort`] program to choose from.
    ///
    /// [`ReusePort`]: super::context::ReusePort
    ReusePortSockets = 20, 8;
}

/// [`SocketMap`] with keys of any [`Plain`] type, such as the addresses and
/// ports of a connection.
#[repr(transparent)]
pub struct SocketHash<K>(Declaration, PhantomData<fn() -> K>);

impl<K: Plain> SocketHash<K> {
    /// Declare room for `entries` sockets.
    ///
    /// # Panics
    ///
    /// The entry count and the width of the key must be nonzero.
    #[must_use]
    pub const fn new(entries: u32) -> Self {
        assert!(entries != 0);
        Self(
            Declaration::new(18, aligned::<K>(), 8, entries, 0),
            PhantomData,
        )
    }
}

/// Events of type `T` in one buffer for each CPU. Prefer [`Ring`], which has
/// one buffer in the order of the events. This one also takes events on
/// kernels before Linux 5.8, and can add the start of a packet to an event.
#[repr(transparent)]
pub struct PerfEvents<T>(Declaration, PhantomData<fn() -> T>);

impl<T: Plain> PerfEvents<T> {
    /// Declare a place for the buffer of each CPU. The loader fills in the
    /// number of CPUs.
    #[must_use]
    pub const fn new() -> Self {
        Self(Declaration::new(4, 4, 4, 0, 0), PhantomData)
    }
}

impl<T: Plain> Default for PerfEvents<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Performance counters that the host opened, one for each CPU.
#[repr(transparent)]
pub struct PerfCounters(Declaration);

impl PerfCounters {
    /// Declare a place for the counter of each CPU. The loader fills in the
    /// number of CPUs.
    #[must_use]
    pub const fn new() -> Self {
        Self(Declaration::new(4, 4, 4, 0, 0))
    }
}

impl Default for PerfCounters {
    fn default() -> Self {
        Self::new()
    }
}

/// What happens to a packet if a map has no target for it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Otherwise {
    /// Drop it and report an error, as `ctx.abort()` does.
    Abort = 0,

    /// Drop it.
    Drop = 1,

    /// Hand it to the network stack.
    Pass = 2,

    /// Send it back out of the interface that received it.
    Transmit = 3,
}

/// A map that can be a value of [`ArrayOfMaps`] and [`HashOfMaps`].
///
/// Linux allows one level, and no map that is tied to a program or to a
/// kernel object.
#[diagnostic::on_unimplemented(
    message = "a map of maps cannot hold `{Self}`",
    note = "it holds hash maps, arrays, queues, stacks, rings and tables of targets"
)]
pub trait InnerMap: sealed::Sealed + 'static {}

mod sealed {
    pub trait Sealed {}
}

macro_rules! inner {
    ($(($($generic:tt)*) $name:ty;)*) => {$(
        impl<$($generic)*> sealed::Sealed for $name {}
        impl<$($generic)*> InnerMap for $name {}
    )*};
}

inner! {
    (K: 'static, V: 'static) HashMap<K, V>;
    (K: 'static, V: 'static) LruHashMap<K, V>;
    (K: 'static, V: 'static) ResizableHashMap<K, V>;
    (K: 'static, V: 'static) PerCpuHashMap<K, V>;
    (K: 'static, V: 'static) LruPerCpuHashMap<K, V>;
    (const N: usize, V: 'static) PrefixMap<N, V>;
    (V: 'static) Array<V>;
    (V: 'static) PerCpuArray<V>;
    () Counters;
    (T: 'static) Queue<T>;
    (T: 'static) Stack<T>;
    (T: 'static) BloomFilter<T>;
    (T: ?Sized + 'static) Ring<T>;
    (T: ?Sized + 'static) UserRing<T>;
    () DeviceMap;
    () DeviceHash;
    () XdpSockets;
    () SocketMap;
    (K: 'static) SocketHash<K>;
    () ReusePortSockets;
}

/// Array of maps of the type `M`. A program can switch to another map while
/// it runs, for example when the host replaces a complete table.
///
/// ```ignore
/// #[map]
/// static SHARDS: ArrayOfMaps<HashMap<u64, u64>> = ArrayOfMaps::new(8, HashMap::new(1024));
/// ```
///
/// The host puts the maps in. It makes them with `Object::inner_map`.
#[repr(C)]
pub struct ArrayOfMaps<M> {
    /// This map.
    outer: Extended,

    /// What each value looks like.
    inner: M,
}

impl<M: InnerMap> ArrayOfMaps<M> {
    /// Declare `entries` places for maps like `inner`.
    ///
    /// # Panics
    ///
    /// The entry count must be nonzero.
    #[must_use]
    pub const fn new(entries: u32, inner: M) -> Self {
        assert!(entries != 0);
        Self {
            outer: Extended::new(Declaration::new(12, 4, 4, entries, 0), 0, 0),
            inner,
        }
    }
}

/// Hash map whose values are maps of the type `M`, as in [`ArrayOfMaps`].
#[repr(C)]
pub struct HashOfMaps<K, M> {
    /// This map.
    outer: Extended,

    /// What each value looks like.
    inner: M,

    /// A lookup reads a key.
    key: PhantomData<fn() -> K>,
}

impl<K: Plain, M: InnerMap> HashOfMaps<K, M> {
    /// Declare room for `entries` maps like `inner`.
    ///
    /// # Panics
    ///
    /// The entry count and the width of the key must be nonzero.
    #[must_use]
    pub const fn new(entries: u32, inner: M) -> Self {
        assert!(entries != 0);
        let plain = Declaration::new(13, aligned::<K>(), 4, entries, 0);
        Self {
            outer: Extended::new(plain, 0, 0),
            inner,
            key: PhantomData,
        }
    }
}

macro_rules! storages {
    ($($(#[$doc:meta])* $name:ident = $kind:literal;)*) => {$(
        $(#[$doc])*
        #[repr(transparent)]
        pub struct $name<T>(Extended, PhantomData<fn() -> T>);

        impl<T: Plain> $name<T> {
            /// Declare the value. It exists for an object only after a
            /// program or the host asks for it.
            ///
            /// # Panics
            ///
            /// The value must have a nonzero width and need at most the
            /// eight-byte alignment that the kernel gives it.
            #[allow(clippy::new_without_default, reason = "a declaration has no default")]
            #[must_use]
            pub const fn new() -> Self {
                let plain = Declaration::new($kind, 4, value::<T>($kind), 0, ON_DEMAND);
                Self(Extended::new(plain, 0, record::BYTES), PhantomData)
            }
        }
    )*};
}

storages! {
    /// A value attached to each socket. Linux removes it with the socket.
    SocketStorage = 24;

    /// A value attached to each file's inode, for [`Lsm`] and other tracing
    /// programs. Linux must have the BPF security module enabled.
    ///
    /// [`Lsm`]: super::context::Lsm
    InodeStorage = 28;

    /// A value attached to each thread. Linux removes it with the thread.
    TaskStorage = 29;

    /// A value attached to each cgroup. Linux removes it with the cgroup.
    CgroupStorage = 32;
}

macro_rules! attached {
    ($($(#[$doc:meta])* $name:ident = $kind:literal;)*) => {$(
        $(#[$doc])*
        #[repr(transparent)]
        pub struct $name<T>(Declaration, PhantomData<fn() -> T>);

        impl<T: Plain> $name<T> {
            /// Declare the value, zero when the program is attached.
            ///
            /// # Panics
            ///
            /// The value must have a nonzero width and need at most the
            /// eight-byte alignment that the kernel gives it.
            #[allow(clippy::new_without_default, reason = "a declaration has no default")]
            #[must_use]
            pub const fn new() -> Self {
                Self(Declaration::new($kind, 8, value::<T>($kind), 0, 0), PhantomData)
            }
        }
    )*};
}

attached! {
    /// A value for each cgroup to which the program is attached. Linux has
    /// deprecated it. Prefer [`CgroupStorage`] on Linux 6.2 or later.
    AttachedStorage = 19;

    /// [`AttachedStorage`] with a separate value for each CPU. Linux has
    /// deprecated it. Prefer [`CgroupStorage`] on Linux 6.2 or later.
    PerCpuAttachedStorage = 21;
}

macro_rules! flags {
    ($(($($generic:tt)*) $name:ty: $($field:tt).+;)*) => {$(
        impl<$($generic)*> $name {
            /// Add Linux creation flags, such as `BPF_F_RDONLY_PROG`. Linux
            /// checks which ones the kind of map accepts.
            #[must_use]
            pub const fn with_flags(mut self, flags: u32) -> Self {
                self.$($field).+.flags |= flags;
                self
            }
        }
    )*};
}

flags! {
    (K, V) HashMap<K, V>: 0;
    (K, V) LruHashMap<K, V>: 0;
    (K, V) ResizableHashMap<K, V>: 0;
    (K, V) PerCpuHashMap<K, V>: 0;
    (K, V) LruPerCpuHashMap<K, V>: 0;
    (const N: usize, V) PrefixMap<N, V>: 0;
    (V) Array<V>: 0;
    (V) PerCpuArray<V>: 0;
    (T) Queue<T>: 0;
    (T) Stack<T>: 0;
    (T) BloomFilter<T>: 0.plain;
    (T: ?Sized) Ring<T>: 0;
    (T: ?Sized) UserRing<T>: 0;
    () ProgramTable: 0;
    () Cgroups: 0;
    () DeviceMap: 0;
    () DeviceHash: 0;
    () CpuMap: 0;
    () XdpSockets: 0;
    () SocketMap: 0;
    (K) SocketHash<K>: 0;
    () ReusePortSockets: 0;
    (T) PerfEvents<T>: 0;
    () PerfCounters: 0;
    (M) ArrayOfMaps<M>: outer.plain;
    (K, M) HashOfMaps<K, M>: outer.plain;
    (T) SocketStorage<T>: 0.plain;
    (T) InodeStorage<T>: 0.plain;
    (T) TaskStorage<T>: 0.plain;
    (T) CgroupStorage<T>: 0.plain;
    (T) AttachedStorage<T>: 0;
    (T) PerCpuAttachedStorage<T>: 0;
}

/// Internal bound on the set of map definitions.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a map",
    note = "`#[map]` accepts the maps of `rsl_ebpf::producer`, such as `HashMap<K, V>`, `Array<V>`, `Ring<T>` and `Counters`"
)]
pub trait Map {
    /// Parts of its values that belong to Linux, or of the values of the maps
    /// inside it.
    #[doc(hidden)]
    const FIELDS: Fields = Fields::NONE;
}

macro_rules! maps {
    ($(($($generic:tt)*) $name:ty $(, $value:ty)?;)*) => {$(
        impl<$($generic)*> Map for $name {
            $(const FIELDS: Fields = <$value>::FIELDS;)?
        }
    )*};
}

maps! {
    (K, V: Plain) HashMap<K, V>, V;
    (K, V: Plain) LruHashMap<K, V>, V;
    (K, V: Plain) ResizableHashMap<K, V>, V;
    (K, V: Plain) PerCpuHashMap<K, V>, V;
    (K, V: Plain) LruPerCpuHashMap<K, V>, V;
    (const N: usize, V: Plain) PrefixMap<N, V>, V;
    (V: Plain) Array<V>, V;
    (V: Plain) PerCpuArray<V>, V;
    () Counters;
    (const DEPTH: usize) StackTrace<DEPTH>;
    (T) Queue<T>;
    (T) Stack<T>;
    (T) BloomFilter<T>;
    (T: ?Sized) Ring<T>;
    (T: ?Sized) UserRing<T>;
    (T) Arena<T>;
    () ProgramTable;
    () Cgroups;
    () DeviceMap;
    () DeviceHash;
    () CpuMap;
    () XdpSockets;
    () SocketMap;
    (K) SocketHash<K>;
    () ReusePortSockets;
    (T) PerfEvents<T>;
    () PerfCounters;
    (M: Map) ArrayOfMaps<M>, M;
    (K, M: Map) HashOfMaps<K, M>, M;
    (T: Plain) SocketStorage<T>, T;
    (T: Plain) InodeStorage<T>, T;
    (T: Plain) TaskStorage<T>, T;
    (T: Plain) CgroupStorage<T>, T;
    (T: Plain) AttachedStorage<T>, T;
    (T: Plain) PerCpuAttachedStorage<T>, T;
}

/// Restrict the map macro to declarations recognized by this crate.
#[doc(hidden)]
pub const fn declare_map<T: Map>(value: T) -> T {
    value
}

/// Length of [`field_record`].
#[doc(hidden)]
#[must_use]
pub const fn field_words<T: Map>() -> usize {
    T::FIELDS.words()
}

/// What the loader has to tell Linux about the values of a map.
#[doc(hidden)]
#[must_use]
pub const fn field_record<T: Map, const N: usize>() -> [u32; N] {
    T::FIELDS.record()
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    #[test]
    fn declarations_are_five_native_words() {
        let hash = HashMap::<u32, u64>::new(16);
        assert_eq!(core::mem::size_of_val(&hash), 20);
        assert_eq!(
            (hash.0.kind, hash.0.key, hash.0.value, hash.0.entries),
            (1, 4, 8, 16)
        );
        assert_eq!(size_of::<Ring<u64>>(), 20);
        assert_eq!(size_of::<Counters>(), 20);
        let stacks = StackTrace::<12>::new(256, crate::stack::Format::BuildIds);
        assert_eq!(size_of_val(&stacks), 20);
        assert_eq!(
            (stacks.0.kind, stacks.0.key, stacks.0.value, stacks.0.flags),
            (7, 4, 384, 32)
        );
        assert_eq!(core::mem::offset_of!(Declaration, entries), 12);
        assert_eq!(core::mem::offset_of!(Declaration, flags), 16);
        let ring = Ring::<[u64; 2]>::new(4096);
        assert_eq!((ring.0.kind, ring.0.entries), (27, 4096));
        let array = Counters::new(3);
        assert_eq!((array.0.kind, array.0.value, array.0.flags), (6, 8, 8));
    }

    #[test]
    fn a_ring_accepts_only_events_that_linux_can_reserve() {
        assert_eq!(Ring::<[u8; 4080]>::new(4096).0.entries, 4096);
        assert_eq!(Ring::<u64>::overwriting(4096).0.flags, 1 << 19);
        assert!(std::panic::catch_unwind(|| Ring::<[u8; 4081]>::new(4096)).is_err());
        assert!(std::panic::catch_unwind(|| Ring::<u64>::new(4095)).is_err());
        assert_eq!(Ring::<[u8]>::new(4096).0.entries, 4096);
        assert_eq!(UserRing::<[u8; 4088]>::new(4096).0.entries, 4096);
        assert!(std::panic::catch_unwind(|| UserRing::<[u8; 4089]>::new(4096)).is_err());
        assert!(std::panic::catch_unwind(|| Ring::<[u8]>::new(16)).is_err());
    }

    #[test]
    fn a_hash_needs_entries_and_nonzero_widths() {
        assert!(std::panic::catch_unwind(|| HashMap::<u64, u64>::new(0)).is_err());
        assert!(std::panic::catch_unwind(|| HashMap::<[u8; 0], u64>::new(1)).is_err());
        assert!(std::panic::catch_unwind(|| HashMap::<u64, [u8; 0]>::new(1)).is_err());
    }

    /// Words of a definition as the loader finds them in the object.
    fn words<T: Map, const N: usize>(map: &T) -> [u32; N] {
        assert_eq!(size_of::<T>(), N * 4);
        assert_eq!(align_of::<T>(), 4);

        // SAFETY: Every map is made of `u32` words without padding, and the
        // assertions check the size and the alignment.
        unsafe { core::ptr::from_ref(map).cast::<[u32; N]>().read() }
    }

    #[test]
    fn maps_with_more_parameters_use_the_marked_form() {
        let mark = record::MARK;
        let bloom = BloomFilter::<u64>::new(100, 3).with_flags(64);
        assert_eq!(words(&bloom), [30, 0, 8, 100, 64, mark, 3, 0, 0]);
        let arena = Arena::<[u64; 3]>::new(5).with_flags(1 << 2);
        assert_eq!(
            words(&arena),
            [33, 0, 0, 5, 1 << 2 | 1 << 10, mark, 24, 0, 0]
        );
        for flag in [1 << 17, 1 << 18] {
            let flagged = || Arena::<u8>::new(1).with_flags(flag);
            assert!(std::panic::catch_unwind(flagged).is_err());
        }
        let storage = TaskStorage::<[u32; 3]>::new();
        assert_eq!(words(&storage), [29, 4, 12, 0, 1, mark, 0, 0, 1]);

        assert!(std::panic::catch_unwind(|| Arena::<[u8; 4097]>::new(1)).is_err());
        assert!(std::panic::catch_unwind(|| Arena::<u8>::new(1_048_561)).is_err());
        assert_eq!(Arena::<u8>::new(1_048_560).0.extra, 1);

        let array = ArrayOfMaps::new(2, HashMap::<u32, u64>::new(4));
        assert_eq!(
            words(&array),
            [12, 4, 4, 2, 0, mark, 0, 0, 0, 1, 4, 8, 4, 0]
        );
        let hash = HashOfMaps::<u64, _>::new(2, Array::<u32>::new(9));
        assert_eq!(words(&hash), [13, 8, 4, 2, 0, mark, 0, 0, 0, 2, 4, 4, 9, 0]);
    }

    #[test]
    fn every_map_declaration_supports_with_flags() {
        const FLAG: u32 = 1 << 7; // BPF_F_RDONLY_PROG
        fn check_flags<T: Map, const N: usize>(map: &T) {
            assert_ne!(words::<T, N>(map)[4] & FLAG, 0);
        }
        check_flags::<_, 5>(&HashMap::<u32, u64>::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&LruHashMap::<u32, u64>::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&ResizableHashMap::<u32, u64>::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&PerCpuHashMap::<u32, u64>::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&LruPerCpuHashMap::<u32, u64>::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&PrefixMap::<8, u64>::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&Array::<u64>::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&PerCpuArray::<u64>::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&Queue::<u64>::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&Stack::<u64>::new(1).with_flags(FLAG));
        check_flags::<_, 9>(&BloomFilter::<u64>::new(1, 2).with_flags(FLAG));
        check_flags::<_, 5>(&Ring::<u64>::new(4096).with_flags(FLAG));
        check_flags::<_, 5>(&UserRing::<u64>::new(4096).with_flags(FLAG));
        check_flags::<_, 9>(&Arena::<u64>::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&ProgramTable::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&Cgroups::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&DeviceMap::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&DeviceHash::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&CpuMap::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&XdpSockets::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&SocketMap::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&SocketHash::<u32>::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&ReusePortSockets::new(1).with_flags(FLAG));
        check_flags::<_, 5>(&PerfEvents::<u64>::new().with_flags(FLAG));
        check_flags::<_, 5>(&PerfCounters::new().with_flags(FLAG));
        check_flags::<_, 14>(&ArrayOfMaps::new(1, Array::<u64>::new(1)).with_flags(FLAG));
        check_flags::<_, 14>(&HashOfMaps::<u32, _>::new(1, Array::<u64>::new(1)).with_flags(FLAG));
        check_flags::<_, 9>(&SocketStorage::<u64>::new().with_flags(FLAG));
        check_flags::<_, 9>(&InodeStorage::<u64>::new().with_flags(FLAG));
        check_flags::<_, 9>(&TaskStorage::<u64>::new().with_flags(FLAG));
        check_flags::<_, 9>(&CgroupStorage::<u64>::new().with_flags(FLAG));
        check_flags::<_, 5>(&AttachedStorage::<u64>::new().with_flags(FLAG));
        check_flags::<_, 5>(&PerCpuAttachedStorage::<u64>::new().with_flags(FLAG));
    }
}
