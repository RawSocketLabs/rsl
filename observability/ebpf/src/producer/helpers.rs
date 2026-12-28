//! On the BPF target the Linux helper IDs are function immediates.

use core::mem::transmute;

use super::{Counters, HashMap, Ring, StackTrace};
use crate::Plain;
use crate::maps::Update;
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

impl<T: Plain> Ring<T> {
    /// Copy an event into the ring and wake a waiting consumer. Returns
    /// false when the event is lost, usually because the ring is full.
    /// Count losses in a separate map.
    #[inline(always)]
    #[must_use = "count a lost event"]
    pub fn send(&'static self, event: &T) -> bool {
        type Output = unsafe extern "C" fn(*const (), *const u8, u64, u64) -> i64;

        // SAFETY: Helper 130 synchronously copies the event, whose bytes
        // are all initialized because T is Plain. The verifier validates
        // the map and source memory.
        let status = unsafe {
            transmute::<usize, Output>(130)(
                (&raw const *self).cast(),
                (&raw const *event).cast(),
                size_of::<T>() as u64,
                0,
            )
        };
        status == 0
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

mod sealed {
    pub trait Sealed {}
}

/// An integer for which every combination of bytes is a valid value, so a
/// read that races with a writer still yields an integer.
pub trait Word: Plain + sealed::Sealed {}

macro_rules! words {
    ($($ty:ty)*) => {$(
        impl sealed::Sealed for $ty {}
        impl Word for $ty {}
    )*};
}

words!(u32 u64 i32 i64);

impl<K: Plain, V: Word> HashMap<K, V> {
    /// Copy an integer value, returning `None` for a missing key.
    ///
    /// The value is current when read. Another CPU can replace it, or delete
    /// the key and reuse its slot for a different key, before you act on it.
    /// Linux does not promise that its own copy into the map is atomic, so a
    /// read during a write can also mix bytes of the old and new value.
    /// Use a key that only this program writes, such as the current thread.
    /// For a struct value see [`HashMap::lookup`].
    #[inline(always)]
    #[must_use]
    pub fn get(&'static self, key: &K) -> Option<V> {
        // SAFETY: A word is copied by one aligned volatile load. Whatever a
        // concurrent writer leaves there is still a valid integer.
        unsafe { self.lookup(key) }
    }
}

impl<K: Plain, V: Plain> HashMap<K, V> {
    /// Copy a value of any size, returning `None` for a missing key.
    /// No reference into kernel memory escapes the operation.
    ///
    /// # Safety
    ///
    /// For the duration of the copy exclude all concurrent mutation,
    /// replacement or deletion of this key, including by nested hooks or
    /// userspace. Volatile access does not synchronize writers.
    #[inline(always)]
    #[must_use]
    pub unsafe fn lookup(&'static self, key: &K) -> Option<V> {
        type Lookup = unsafe extern "C" fn(*const (), *const u8) -> *const u8;

        // SAFETY: Helper 1 reads a key whose exact width is declared by
        // this map. The verifier tracks the nullable result.
        let value = unsafe {
            transmute::<usize, Lookup>(1)((&raw const *self).cast(), (&raw const *key).cast())
        };
        if value.is_null() {
            return None;
        }

        // SAFETY: The value holds the initialized bytes of a V. The kernel
        // aligns it to eight bytes, the most `HashMap::new` accepts, and the
        // caller excludes concurrent changes.
        Some(unsafe { value.cast::<V>().read_volatile() })
    }

    /// Store a value. [`Update::Any`] inserts or replaces it. The other
    /// modes require the key to be absent or present.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, including a full map.
    #[inline(always)]
    pub fn update(&'static self, key: &K, value: &V, mode: Update) -> Result<(), i64> {
        type Store = unsafe extern "C" fn(*const (), *const u8, *const u8, u64) -> i64;

        // SAFETY: Helper 2 synchronously reads one key and one value, whose
        // bytes are all initialized. The kernel validates the update mode.
        let status = unsafe {
            transmute::<usize, Store>(2)(
                (&raw const *self).cast(),
                (&raw const *key).cast(),
                (&raw const *value).cast(),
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
    pub fn delete(&'static self, key: &K) -> Result<(), i64> {
        type Delete = unsafe extern "C" fn(*const (), *const u8) -> i64;

        // SAFETY: Helper 3 reads exactly one key from the caller.
        let status = unsafe {
            transmute::<usize, Delete>(3)((&raw const *self).cast(), (&raw const *key).cast())
        };
        if status == 0 { Ok(()) } else { Err(status) }
    }
}
