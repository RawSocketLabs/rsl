//! Refuse calls with an error of choice, and change sysctl values.

use super::{
    CgroupDevice, CgroupSock, CgroupSockAddr, CgroupSockOpt, CgroupSysctl, Context, LsmCgroup,
    SysctlAccess, Verdict,
};
use crate::producer::helpers::{size, status};
use crate::producer::raw;
use crate::{Plain, Text};

macro_rules! refusals {
    ($($kind:ident)*) => {$(
        impl Context<'_, $kind> {
            /// Make the call fail with this error, such as 111 for
            /// `ECONNREFUSED`. A number that is not an error means `EPERM`.
            ///
            /// Linux refuses this in the `recvmsg`, `getpeername` and
            /// `getsockname` programs, which cannot make a call fail.
            #[inline(always)]
            pub fn deny_with(&self, errno: u16) -> Verdict<$kind> {
                // SAFETY: The helper takes a number and always succeeds.
                unsafe { raw::set_retval(-i32::from(errno)) };
                self.deny()
            }
        }
    )*};
}

refusals!(CgroupSock CgroupSockAddr CgroupSockOpt CgroupSysctl CgroupDevice LsmCgroup);

/// Get text from a helper that returns its length or a negative error.
#[inline(always)]
fn text<const N: usize>(
    call: impl FnOnce(*mut core::ffi::c_char, u64) -> i64,
) -> Result<Text<N>, i64>
where
    Text<N>: Plain,
{
    let mut text = Text::empty();
    let len = call(text.as_mut_ptr().cast(), N as u64);
    if len < 0 { Err(len) } else { Ok(text) }
}

impl SysctlAccess<'_> {
    /// Path below `/proc/sys`, such as `net/ipv4/tcp_mem`.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for a longer path.
    #[inline(always)]
    pub fn path<const N: usize>(&self) -> Result<Text<N>, i64>
    where
        Text<N>: Plain,
    {
        // SAFETY: The helper takes the live context and writes at most the
        // given number of bytes.
        text(|to, size| unsafe { raw::sysctl_get_name(self.handle(), to, size, 0) })
    }

    /// Last part of the path, such as `tcp_mem`.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for a longer name.
    #[inline(always)]
    pub fn name<const N: usize>(&self) -> Result<Text<N>, i64>
    where
        Text<N>: Plain,
    {
        // SAFETY: As above.
        text(|to, size| unsafe { raw::sysctl_get_name(self.handle(), to, size, 1) })
    }

    /// The value before the access, as a read shows it, so usually with a
    /// newline at its end.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for a longer value and for
    /// one that cannot be read.
    #[inline(always)]
    pub fn current<const N: usize>(&self) -> Result<Text<N>, i64>
    where
        Text<N>: Plain,
    {
        // SAFETY: As above.
        text(|to, size| unsafe { raw::sysctl_get_current_value(self.handle(), to, size) })
    }

    /// The value that the call writes, with a newline only if the caller
    /// wrote one.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for a longer value and for
    /// a call that reads.
    #[inline(always)]
    pub fn new_value<const N: usize>(&self) -> Result<Text<N>, i64>
    where
        Text<N>: Plain,
    {
        // SAFETY: As above.
        text(|to, size| unsafe { raw::sysctl_get_new_value(self.handle(), to, size) })
    }

    /// Write another value instead, such as `b"600"`.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for a call that reads.
    #[inline(always)]
    pub fn replace<const N: usize>(&self, value: &[u8; N]) -> Result<(), i64> {
        // SAFETY: The helper takes the live context and reads the array.
        status(unsafe {
            raw::sysctl_set_new_value(
                self.handle(),
                value.as_ptr().cast(),
                u64::from(size::<[u8; N]>()),
            )
        })
    }
}
