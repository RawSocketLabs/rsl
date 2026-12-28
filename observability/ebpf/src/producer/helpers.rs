//! On this target the Linux BPF helper IDs are function immediates.

use core::mem::transmute;

use super::{Counters, Ring, StackTrace};
use crate::stack::{Id, Space};

impl<const DEPTH: usize> StackTrace<DEPTH> {
    /// Intern a stack and return its map-local key. Skip up to 255
    /// leaf frames. This never requests replacement or hash-only matches.
    ///
    /// # Safety
    ///
    /// Pass the unmodified live context for this invocation of a program
    /// type that permits `bpf_get_stackid`.
    ///
    /// # Errors
    ///
    /// Returns the signed helper error for a collision, full map,
    /// unavailable stack or other kernel failure. Zero is a valid ID.
    #[must_use = "account for failed stack captures"]
    #[inline(always)]
    pub unsafe fn capture(
        &'static self,
        context: *const u8,
        space: Space,
        skip: u8,
    ) -> Result<Id, i64> {
        type GetStackId<const D: usize> =
            unsafe extern "C" fn(*const u8, *const StackTrace<D>, u64) -> i64;

        // SAFETY: Helper 27 receives the original invocation context,
        // a verifier-resolved stack map and defined flag bits.
        let result =
            unsafe { transmute::<usize, GetStackId<DEPTH>>(27)(context, self, space.flags(skip)) };
        Id::from_helper(result)
    }
}

/// Return the cookie associated with this attachment. RSL numbers the
/// sites of a USDT event from one, ordered by file offset.
///
/// # Safety
///
/// Pass the unmodified context pointer for this invocation of a program
/// type supporting `bpf_get_attach_cookie`.
#[inline(always)]
#[must_use]
pub unsafe fn attach_cookie(context: *const u8) -> u64 {
    // SAFETY: Helper 174 requires the original context, as above.
    unsafe { transmute::<usize, unsafe extern "C" fn(*const u8) -> u64>(174)(context) }
}

/// Thread group in the high 32 bits and thread ID in the low 32 bits,
/// as reported by the kernel's initial PID namespace.
#[inline(always)]
#[must_use]
pub fn pid_tgid() -> u64 {
    // SAFETY: Helper 14 has no arguments and returns an unsigned word.
    unsafe { transmute::<usize, unsafe extern "C" fn() -> u64>(14)() }
}

/// Monotonic nanoseconds since boot, excluding suspended time.
#[inline(always)]
#[must_use]
pub fn monotonic_ns() -> u64 {
    // SAFETY: Helper 5 takes no arguments and returns kernel monotonic time.
    unsafe { transmute::<usize, unsafe extern "C" fn() -> u64>(5)() }
}

impl Ring {
    /// Copy a fully initialized event with adaptive wakeup. Returns false
    /// on loss, including a full ring. Count failures in a separate map.
    #[inline(always)]
    #[must_use]
    pub fn output<const N: usize>(&'static self, event: &[u8; N]) -> bool {
        type Output = unsafe extern "C" fn(*const Ring, *const u8, u64, u64) -> i64;

        // SAFETY: Helper 130 synchronously copies exactly N initialized
        // bytes. The verifier validates the map and source memory.
        unsafe { transmute::<usize, Output>(130)(self, event.as_ptr(), N as u64, 0) == 0 }
    }
}

impl Counters {
    /// Add one to this CPU's slot. A missing index returns false.
    /// This is a wrapping load and store. Use only for non-reentrant
    /// observation as nesting can lose increments.
    #[inline(always)]
    #[must_use]
    pub fn increment(&'static self, index: u32) -> bool {
        type Lookup = unsafe extern "C" fn(*const Counters, *const u32) -> *mut u64;

        // SAFETY: Helper 1 reads a four-byte key. The verifier requires
        // a valid map descriptor and tracks the nullable result.
        let slot = unsafe { transmute::<usize, Lookup>(1)(self, &raw const index) };
        if slot.is_null() {
            return false;
        }

        // SAFETY: Per-CPU u64 slots are aligned and live for this invocation.
        // BPF execution stays on this CPU and userspace has read-only access.
        unsafe { slot.write_volatile(slot.read_volatile().wrapping_add(1)) };
        true
    }
}

impl<const K: usize, const V: usize> super::HashMap<K, V> {
    /// Copy a value from the current map, returning `None` for a miss.
    /// No reference into kernel memory escapes the operation.
    ///
    /// # Safety
    ///
    /// For the duration of the copy exclude all concurrent mutation,
    /// replacement or deletion of this key, including by nested hooks or
    /// userspace. Volatile access does not synchronize writers.
    #[inline(always)]
    #[must_use]
    pub unsafe fn lookup(&'static self, key: &[u8; K]) -> Option<[u8; V]> {
        type Lookup = unsafe extern "C" fn(*const (), *const u8) -> *const u8;

        // SAFETY: Helper 1 reads a key whose exact width is declared by
        // this map. The verifier tracks the nullable result.
        let value =
            unsafe { transmute::<usize, Lookup>(1)((&raw const *self).cast(), key.as_ptr()) };
        if value.is_null() {
            return None;
        }

        // SAFETY: The map has V initialized bytes per value. Byte arrays
        // need no alignment and the caller excludes concurrent changes.
        Some(unsafe { value.cast::<[u8; V]>().read_volatile() })
    }

    /// Insert or replace a value under the requested existence condition.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, including a full map.
    #[inline(always)]
    pub fn update(
        &'static self,
        key: &[u8; K],
        value: &[u8; V],
        mode: crate::maps::Update,
    ) -> Result<(), i64> {
        type Update = unsafe extern "C" fn(*const (), *const u8, *const u8, u64) -> i64;

        // SAFETY: Helper 2 synchronously reads K and V initialized bytes
        // from the caller's arrays. The kernel validates the update mode.
        let status = unsafe {
            transmute::<usize, Update>(2)(
                (&raw const *self).cast(),
                key.as_ptr(),
                value.as_ptr(),
                mode as u64,
            )
        };
        if status == 0 { Ok(()) } else { Err(status) }
    }

    /// Remove a key.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, including a missing key.
    #[inline(always)]
    pub fn delete(&'static self, key: &[u8; K]) -> Result<(), i64> {
        type Delete = unsafe extern "C" fn(*const (), *const u8) -> i64;

        // SAFETY: Helper 3 reads exactly K bytes from the caller's key.
        let status =
            unsafe { transmute::<usize, Delete>(3)((&raw const *self).cast(), key.as_ptr()) };
        if status == 0 { Ok(()) } else { Err(status) }
    }
}
