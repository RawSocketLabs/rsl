//! Maps and memory: the methods that call the kernel.

use core::ffi::{CStr, c_void};
use core::mem::MaybeUninit;

use super::{Counters, HashMap, KernelPtr, Ring, StackTrace, UserPtr, raw};
use crate::maps::Update;
use crate::stack::{Id, Space};
use crate::{Plain, Text};

/// Convert the result of a helper that returns zero or a negative error.
#[inline(always)]
pub(super) fn status(code: i64) -> Result<(), i64> {
    if code == 0 { Ok(()) } else { Err(code) }
}

/// Size of a value as the kernel counts it.
#[inline(always)]
pub(super) const fn size<T>() -> u32 {
    const { assert!(size_of::<T>() <= 512, "a program has 512 bytes of stack") };
    #[allow(clippy::cast_possible_truncation)]
    let size = size_of::<T>() as u32;
    size
}

/// Get a value from a helper that writes it to the given address.
///
/// # Safety
///
/// Unless the call returns a negative error, it must have written every byte.
#[inline(always)]
pub(super) unsafe fn fill<T: Plain>(call: impl FnOnce(*mut c_void, u32) -> i64) -> Result<T, i64> {
    let mut value = MaybeUninit::<T>::uninit();
    let status = call(value.as_mut_ptr().cast(), size::<T>());
    if status < 0 {
        Err(status)
    } else {
        // SAFETY: The caller promises that success initialized every byte,
        // and any bytes are a T.
        Ok(unsafe { value.assume_init() })
    }
}

/// Address of a map for a helper.
#[inline(always)]
const fn map<T>(map: &'static T) -> *mut c_void {
    (&raw const *map).cast_mut().cast()
}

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
        // SAFETY: The helper receives the original invocation context, a
        // verifier-resolved stack map and defined flag bits.
        let result =
            unsafe { raw::get_stackid(context.cast_mut().cast(), map(self), space.flags(skip)) };
        Id::from_helper(result)
    }
}

macro_rules! reads {
    ($pointer:ident, $value:ident, $text:ident) => {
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
                // SAFETY: The helper writes all of the value or fails, and
                // accepts any address to read from.
                unsafe { fill(|to, size| raw::$value(to, size, self.address() as *const _)) }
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
                let mut text = Text::empty();

                // SAFETY: The helper writes at most N bytes, ending in zero,
                // and accepts any address to read from. The rest of the text
                // is already zero.
                let status = unsafe {
                    let to = text.as_mut_ptr().cast();
                    raw::$text(to, size::<Text<N>>(), self.address() as *const _)
                };
                if status < 0 { Err(status) } else { Ok(text) }
            }
        }
    };
}

reads!(UserPtr, probe_read_user, probe_read_user_str);
reads!(KernelPtr, probe_read_kernel, probe_read_kernel_str);

impl<T: Plain> UserPtr<T> {
    /// Copy the value and wait for memory that is not loaded. Only a
    /// `sleepable` program can do this.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for an invalid address.
    #[inline(always)]
    pub fn read_waiting(self) -> Result<T, i64> {
        // SAFETY: The helper writes all of the value or fails, and accepts
        // any address to read from.
        unsafe { fill(|to, size| raw::copy_from_user(to, size, self.address() as *const _)) }
    }

    /// Replace the value in the memory of the current process. Linux logs a
    /// warning when it loads a program with this, and refuses it in lockdown.
    ///
    /// # Safety
    ///
    /// The process must cope with the change at any moment. Its compiler
    /// assumed that only its own code writes there.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for memory that is not
    /// loaded or not writable.
    #[inline(always)]
    pub unsafe fn write(self, value: &T) -> Result<(), i64> {
        // SAFETY: The helper reads the initialized value and checks the
        // address. The caller answers for the process.
        status(unsafe {
            raw::probe_write_user(
                self.address() as *mut _,
                (&raw const *value).cast(),
                size::<T>(),
            )
        })
    }
}

impl<const N: usize> Text<N> {
    /// Is this text the same as the other? Compares up to the first zero
    /// byte. `N` bytes without one only have to match the start of `other`.
    #[inline(always)]
    #[must_use]
    pub fn is(&self, other: &'static CStr) -> bool {
        // SAFETY: The helper reads at most N bytes of the first text, and the
        // other is constant and ends in zero.
        unsafe { raw::strncmp((&raw const *self).cast(), size::<Self>(), other.as_ptr()) == 0 }
    }

    /// The number at the start of the text, after any spaces. `0x` starts a
    /// hexadecimal and `0` an octal one.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for text without a number
    /// and for one that does not fit.
    #[inline(always)]
    pub fn to_i64(&self) -> Result<i64, i64> {
        // SAFETY: The helper reads at most N bytes and writes the result
        // unless it fails.
        unsafe { fill(|to, _| raw::strtol((&raw const *self).cast(), N as u64, 0, to.cast())) }
    }

    /// As [`Self::to_i64`], for a number without a sign.
    ///
    /// # Errors
    ///
    /// As for [`Self::to_i64`].
    #[inline(always)]
    pub fn to_u64(&self) -> Result<u64, i64> {
        // SAFETY: As above.
        unsafe { fill(|to, _| raw::strtoul((&raw const *self).cast(), N as u64, 0, to.cast())) }
    }
}

impl<T: Plain> Ring<T> {
    /// Copy an event into the ring and wake a waiting consumer. Returns
    /// false when the event is lost, usually because the ring is full.
    /// Count losses in a separate map.
    #[inline(always)]
    #[must_use = "count a lost event"]
    pub fn send(&'static self, event: &T) -> bool {
        // SAFETY: The helper synchronously copies the event, whose bytes are
        // all initialized because T is Plain. It does not write to it. The
        // verifier validates the map and source memory.
        let status = unsafe {
            raw::ringbuf_output(
                map(self),
                (&raw const *event).cast_mut().cast(),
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
        // SAFETY: The helper reads a four-byte key. The verifier requires a
        // valid map descriptor and tracks the nullable result.
        let slot = unsafe { raw::map_lookup_elem(map(self), (&raw const index).cast()) };
        let slot = slot.cast::<u64>();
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
        // SAFETY: The helper reads a key whose exact width is declared by
        // this map. The verifier tracks the nullable result.
        let value = unsafe { raw::map_lookup_elem(map(self), (&raw const *key).cast()) };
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
        // SAFETY: The helper synchronously reads one key and one value, whose
        // bytes are all initialized. The kernel validates the update mode.
        status(unsafe {
            raw::map_update_elem(
                map(self),
                (&raw const *key).cast(),
                (&raw const *value).cast(),
                mode as u64,
            )
        })
    }

    /// Remove a key.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, including a missing key.
    #[inline(always)]
    pub fn delete(&'static self, key: &K) -> Result<(), i64> {
        // SAFETY: The helper reads exactly one key from the caller.
        status(unsafe { raw::map_delete_elem(map(self), (&raw const *key).cast()) })
    }
}
