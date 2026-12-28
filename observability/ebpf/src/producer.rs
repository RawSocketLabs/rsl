//! Kernel-side declarations and helpers for Rust BPF programs.
//!
//! Place each declaration in a `maps` section on a named, exported static.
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

#[cfg(target_arch = "bpf")]
mod helpers;
#[cfg(target_arch = "bpf")]
pub use helpers::{monotonic_ns, pid_tgid};

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(core::mem::offset_of!(Declaration, entries), 12);
        assert_eq!(core::mem::offset_of!(Declaration, flags), 16);
        let ring = Ring::new(4096);
        assert_eq!((ring.0.kind, ring.0.entries), (27, 4096));
        let array = Counters::new(3);
        assert_eq!((array.0.kind, array.0.value, array.0.flags), (6, 8, 8));
    }
}
