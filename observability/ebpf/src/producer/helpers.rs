//! On the BPF target the Linux helper IDs are function immediates.

use core::mem::{MaybeUninit, transmute};

use super::{Counters, HashMap, KernelPtr, Ring, StackTrace, UserPtr};
use crate::maps::Update;
use crate::stack::{Id, Space};
use crate::{Plain, Text};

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

/// Name of the current thread, at most 15 bytes. A process starts with the
/// name of its executable and any thread can change its own.
#[inline(always)]
#[must_use]
pub fn command() -> Text<16> {
    type Command = unsafe extern "C" fn(*mut u8, u32) -> i64;
    let mut text = Text::empty();

    // SAFETY: Helper 16 writes at most the 16 bytes it is given. It clears
    // them when it fails, which leaves the text empty.
    unsafe { transmute::<usize, Command>(16)(text.as_mut_ptr(), 16) };
    text
}

/// Shared signature of the helpers that copy from an address and report a
/// bad one instead of faulting.
type Probe = unsafe extern "C" fn(*mut u8, u32, u64) -> i64;

/// Copy one value with the helper of this number.
///
/// # Safety
///
/// `HELPER` must be `bpf_probe_read_user` or `bpf_probe_read_kernel`.
#[inline(always)]
unsafe fn copy<const HELPER: usize, T: Plain>(address: u64) -> Result<T, i64> {
    let mut value = MaybeUninit::<T>::uninit();

    // SAFETY: The helper writes exactly this many bytes and accepts any
    // address to read from.
    let status = unsafe {
        #[allow(clippy::cast_possible_truncation)]
        let size = size_of::<T>() as u32;
        transmute::<usize, Probe>(HELPER)(value.as_mut_ptr().cast(), size, address)
    };
    if status == 0 {
        // SAFETY: Success initialized every byte, and any bytes are a T.
        Ok(unsafe { value.assume_init() })
    } else {
        Err(status)
    }
}

/// Copy text up to its zero byte with the helper of this number.
///
/// # Safety
///
/// `HELPER` must be `bpf_probe_read_user_str` or `bpf_probe_read_kernel_str`.
#[inline(always)]
unsafe fn copy_text<const HELPER: usize, const N: usize>(address: u64) -> Result<Text<N>, i64>
where
    Text<N>: Plain,
{
    let mut text = Text::empty();

    // SAFETY: The helper writes at most N bytes, ending in zero, and accepts
    // any address to read from. The rest of the text is already zero.
    let status = unsafe {
        #[allow(clippy::cast_possible_truncation)]
        transmute::<usize, Probe>(HELPER)(text.as_mut_ptr(), N as u32, address)
    };
    if status < 0 { Err(status) } else { Ok(text) }
}

macro_rules! reads {
    ($pointer:ident, $value:literal, $text:literal) => {
        impl<T: Plain> $pointer<T> {
            /// Copy the value onto the program's 512-byte stack.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error for an address that
            /// cannot be read now. A program cannot wait for memory that is
            /// not loaded, so this also happens for a valid address.
            #[inline(always)]
            pub fn read(self) -> Result<T, i64> {
                // SAFETY: This is the helper for this address space.
                unsafe { copy::<$value, T>(self.address()) }
            }
        }

        impl $pointer<u8> {
            /// Copy text that ends in a zero byte, cutting off what does not
            /// fit into `N - 1` bytes. `N` can be at most 128, because a
            /// program has only 512 bytes of stack for all of its values.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error for an address that
            /// cannot be read now, as for [`Self::read`].
            #[inline(always)]
            pub fn read_text<const N: usize>(self) -> Result<Text<N>, i64>
            where
                Text<N>: Plain,
            {
                // SAFETY: This is the text helper for this address space.
                unsafe { copy_text::<$text, N>(self.address()) }
            }
        }
    };
}

reads!(UserPtr, 112, 114);
reads!(KernelPtr, 113, 115);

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
