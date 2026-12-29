//! Results of helpers, and access to the memory of the kernel and of
//! applications.

use core::ffi::{CStr, c_void};
use core::mem::MaybeUninit;

use super::{KernelPtr, UserPtr, raw};
use crate::branch::Branch;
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

/// Let a helper write records of branches, and return how many it wrote.
///
/// # Safety
///
/// The call must write whole records, at most the given number of bytes, and
/// return that number or a negative error.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
#[inline(always)]
pub(super) unsafe fn branches<const N: usize>(
    to: &mut [Branch; N],
    call: impl FnOnce(*mut c_void, u32) -> i64,
) -> Result<u32, i64> {
    // The records may be in a map or a ring, which hold more than the stack.
    let size = size_of_val(to) as u32;
    let written = call(to.as_mut_ptr().cast(), size);
    if written < 0 {
        Err(written)
    } else {
        Ok(written as u32 / size_of::<Branch>() as u32)
    }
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
