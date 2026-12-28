//! Kernel-side declarations and helpers for Rust BPF programs.
//!
//! Use [`crate::program!`], [`crate::map!`], [`crate::global!`] and
//! [`crate::license!`] to export typed declarations. For a hand-written
//! map, place the declaration in `maps` on a named, exported static.
//! The constructors are available for host-side ABI tests. Helpers only
//! exist on the BPF target, which needs just `core` and no crate features.
//!
//! ```
//! use rsl_ebpf::producer::{Counters, Ring};
//!
//! #[unsafe(no_mangle)]
//! #[unsafe(link_section = "maps")]
//! static EVENTS: Ring = Ring::new(64 * 1024);
//!
//! #[unsafe(no_mangle)]
//! #[unsafe(link_section = "maps")]
//! static COUNTS: Counters = Counters::new(2);
//! ```
//!
//! Build an initialized byte array with an explicit event encoding so no
//! struct padding reaches the ring.
//!
//! # On the BPF target
//!
//! | Operation | Meaning |
//! |---|---|
//! | `pid_tgid()` | Current caller in the initial PID namespace, with TGID in the high 32 bits |
//! | `monotonic_ns()` | Time since boot excluding suspend |
//! | `COUNTS.increment(index)` | Increment a per-CPU slot for a non-reentrant workload |
//! | `EVENTS.output(&bytes)` | Submit one initialized byte array. Count a false result as loss. |
//! | `HashMap::update`, `delete` | Change fixed-width entries and check the returned status |
//! | `HashMap::lookup` | Copy an entry. The caller must exclude concurrent changes to this key. |
//! | `StackTrace::capture` | Intern a user or kernel call chain and check the signed helper result. |
//!
//! To see the target-only signatures and safety contracts, run this from
//! the workspace root with the pinned nightly and its `rust-src` component.
//!
//! ```sh
//! cargo +nightly-2026-06-17 doc --locked -p rsl-ebpf --no-deps \
//!   --no-default-features -Z build-std=core --target bpfel-unknown-none --open
//! ```
//!
//! The [hook examples](https://github.com/RawSocketLabs/rsl/blob/main/observability/ebpf/guide/hooks.md)
//! show which event context each program receives.

/// Five native words recognized by the loader's legacy map decoder.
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

/// Kernel hash map with fixed-width byte keys and values. Set the two
/// widths in bytes, for example `HashMap::<8, 8>::new(1024)` for a
/// per-thread timestamp. Keep keys and copied values small enough for
/// the verifier's stack budget.
#[repr(transparent)]
pub struct HashMap<const K: usize, const V: usize>(Declaration);

impl<const K: usize, const V: usize> HashMap<K, V> {
    /// Declare a preallocated hash map.
    ///
    /// # Panics
    ///
    /// Keys and values must have a nonzero width representable as a
    /// Linux u32 and the entry count must be nonzero.
    #[must_use]
    pub const fn new(entries: u32) -> Self {
        assert!(entries != 0);
        assert!(K > 0 && K <= u32::MAX as usize);
        assert!(V > 0 && V <= u32::MAX as usize);

        // The bounds above also apply during constant evaluation.
        #[allow(clippy::cast_possible_truncation)]
        Self(Declaration {
            kind: 1,
            key: K as u32,
            value: V as u32,
            entries,
            flags: 0,
        })
    }
}

/// Non-overwriting kernel ring with a single userspace consumer.
#[repr(transparent)]
pub struct Ring(Declaration);

impl Ring {
    /// Declare a power-of-two capacity in bytes, a multiple of the target's page size.
    ///
    /// # Panics
    ///
    /// A non-power-of-two capacity is invalid.
    #[must_use]
    pub const fn new(bytes: u32) -> Self {
        assert!(bytes.is_power_of_two());
        Self(Declaration {
            kind: 27,
            key: 0,
            value: 0,
            entries: bytes,
            flags: 0,
        })
    }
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
        Self(Declaration {
            kind: 6,
            key: 4,
            value: 8,
            entries,
            flags: 1 << 3,
        })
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
        Self(Declaration {
            kind: 7,
            key: 4,
            value: (DEPTH * format.width()) as u32,
            entries,
            flags: format.flags(),
        })
    }
}

/// An eight-byte read-only thread selection for a producer. Export one
/// static initialized with [`ThreadFilter::disabled`], bind the global to
/// [`ThreadFilter::key`] on the host and call `is_current` **before** reading
/// the event context. A zero binding rejects every thread.
#[repr(transparent)]
pub struct ThreadFilter(u64);

impl ThreadFilter {
    /// Disable collection until a host sets the global.
    #[must_use]
    pub const fn disabled() -> Self {
        Self(0)
    }

    /// Construct the host binding from the TGID (process ID) and TID in
    /// Linux's **initial** PID namespace. Zero in either slot disables it.
    #[must_use]
    pub const fn key(process: u32, thread: u32) -> u64 {
        if process == 0 || thread == 0 {
            0
        } else {
            ((process as u64) << 32) | thread as u64
        }
    }

    /// Match both halves of the identity. Loading the global with a
    /// volatile read preserves the host override through optimization.
    #[must_use]
    #[inline]
    pub fn accepts(&self, identity: u64) -> bool {
        // SAFETY: A live filter contains one initialized, aligned word.
        let owner = unsafe { core::ptr::read_volatile(&raw const self.0) };
        owner != 0 && owner == identity
    }

    /// Is this invocation from the selected, nonzero thread?
    #[cfg(target_arch = "bpf")]
    #[must_use]
    #[inline]
    pub fn is_current(&self) -> bool {
        self.accepts(pid_tgid())
    }
}

pub mod context;
mod declarations;
#[doc(hidden)]
pub use declarations::{declare_global, declare_map, license_bytes};
pub mod x86_64;

#[cfg(target_arch = "bpf")]
mod helpers;
#[cfg(target_arch = "bpf")]
pub use helpers::{attach_cookie, monotonic_ns, pid_tgid};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_filter_requires_both_nonzero_ids() {
        let key = ThreadFilter::key(2, 3);
        assert_eq!(key, 0x0000_0002_0000_0003);
        assert_eq!(ThreadFilter::key(0, 3), 0);
        assert_eq!(ThreadFilter::key(2, 0), 0);
        assert_eq!(size_of::<ThreadFilter>(), size_of::<u64>());
        assert!(!ThreadFilter::disabled().accepts(0));
        assert!(!ThreadFilter::disabled().accepts(key));
        assert!(ThreadFilter(key).accepts(key));
        assert!(!ThreadFilter(key).accepts(ThreadFilter::key(2, 4)));
        assert!(!ThreadFilter(key).accepts(ThreadFilter::key(1, 3)));
    }

    #[test]
    fn declarations_are_five_native_words() {
        let hash = HashMap::<4, 8>::new(16);
        assert_eq!(core::mem::size_of_val(&hash), 20);
        assert_eq!(
            (hash.0.kind, hash.0.key, hash.0.value, hash.0.entries),
            (1, 4, 8, 16)
        );
        assert_eq!(size_of::<Ring>(), 20);
        assert_eq!(size_of::<Counters>(), 20);
        let stacks = StackTrace::<12>::new(256, crate::stack::Format::BuildIds);
        assert_eq!(size_of_val(&stacks), 20);
        assert_eq!(
            (stacks.0.kind, stacks.0.key, stacks.0.value, stacks.0.flags),
            (7, 4, 384, 32)
        );
        assert_eq!(core::mem::offset_of!(Declaration, entries), 12);
        assert_eq!(core::mem::offset_of!(Declaration, flags), 16);
        let ring = Ring::new(4096);
        assert_eq!((ring.0.kind, ring.0.entries), (27, 4096));
        let array = Counters::new(3);
        assert_eq!((array.0.kind, array.0.value, array.0.flags), (6, 8, 8));
    }
}
