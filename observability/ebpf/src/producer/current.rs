//! Facts about the thread, the CPU and the moment in which a program runs.
//! The verifier refuses a function that the program's type does not have.

use super::helpers::{branches, status};
use super::{KernelPtr, raw};
use crate::Text;
use crate::branch::Branch;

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
    // SAFETY: The helper requires the original context, as above.
    unsafe { raw::get_attach_cookie(context.cast_mut().cast()) }
}

/// Copy the branches that this CPU recorded just now, the newest first, and
/// return how many places Linux filled. The places after them keep what they
/// had. Linux 5.16 or later has this for processors of Intel, and later
/// versions also for newer ones of AMD.
///
/// The processor records only while a perf event that asks for it is active
/// on this CPU, for example one with `Sampling::branches`. An event that
/// follows a thread is active only while that thread runs. **Without one,
/// this succeeds all the same and returns old records**, perhaps of another
/// process. The last places can also be empty or old if the processor
/// recorded fewer branches than it can hold. Skip those whose `from` is zero.
///
/// A probe that makes Linux single-step an instruction of an application stops
/// the recording on AMD processors. The profiling guide shows how to avoid it.
///
/// Call this first, because the program's own branches push out older ones.
///
/// # Errors
///
/// Returns a negative Linux error if Linux cannot do this on the processor.
#[inline(always)]
pub fn branch_snapshot<const N: usize>(to: &mut [Branch; N]) -> Result<u32, i64> {
    // SAFETY: The helper writes whole records into the given bytes.
    unsafe { branches(to, |to, size| raw::get_branch_snapshot(to, size, 0)) }
}

/// Name of the current thread, at most 15 bytes. A process starts with the
/// name of its executable and any thread can change its own.
#[inline(always)]
#[must_use]
pub fn command() -> Text<16> {
    let mut text = Text::empty();

    // SAFETY: The helper writes at most the 16 bytes it is given. It clears
    // them when it fails, which leaves the text empty.
    unsafe { raw::get_current_comm(text.as_mut_ptr().cast(), 16) };
    text
}

/// User ID of the current thread in the initial user namespace.
#[inline(always)]
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn uid() -> u32 {
    // SAFETY: The helper has no arguments. The user ID is the lower half.
    unsafe { raw::get_current_uid_gid() as u32 }
}

/// Group ID of the current thread in the initial user namespace.
#[inline(always)]
#[must_use]
pub fn gid() -> u32 {
    // SAFETY: The helper has no arguments. The group ID is the upper half.
    unsafe { (raw::get_current_uid_gid() >> 32) as u32 }
}

/// ID of the cgroup v2 above the current thread at a level, where the root
/// has level zero. `None` if the thread's cgroup is not that deep.
#[inline(always)]
#[must_use]
pub fn cgroup_ancestor_id(level: u16) -> Option<u64> {
    // SAFETY: The helper takes a number and checks it.
    match unsafe { raw::get_current_ancestor_cgroup_id(i32::from(level)) } {
        0 => None,
        id => Some(id),
    }
}

/// The current thread's `struct task_struct`. The verifier knows what it is,
/// so [`KernelPtr::load`] reads its members directly. It refuses bitwise operations on the address.
#[inline(always)]
#[must_use]
pub fn task<T>() -> KernelPtr<T> {
    // SAFETY: The helper has no arguments.
    KernelPtr::from_address(unsafe { raw::get_current_task_btf() } as u64)
}

/// Send a signal to the current process, such as 9 for `SIGKILL`.
///
/// # Errors
///
/// Returns the helper's negative Linux error, for example for a kernel
/// thread.
#[inline(always)]
pub fn signal(number: u32) -> Result<(), i64> {
    // SAFETY: The helper takes a number and checks it.
    status(unsafe { raw::send_signal(number) })
}

/// Send a signal to the current thread only.
///
/// # Errors
///
/// As for [`signal`].
#[inline(always)]
pub fn signal_thread(number: u32) -> Result<(), i64> {
    // SAFETY: The helper takes a number and checks it.
    status(unsafe { raw::send_signal_thread(number) })
}

macro_rules! facts {
    ($($(#[$doc:meta])* $name:ident() -> $ty:ty = $helper:ident;)*) => {$(
        $(#[$doc])*
        #[inline(always)]
        #[must_use]
        pub fn $name() -> $ty {
            // SAFETY: The helper has no arguments.
            unsafe { raw::$helper() }
        }
    )*};
}

facts! {
    /// Thread group in the high 32 bits and thread ID in the low 32 bits,
    /// as reported by the kernel's initial PID namespace.
    pid_tgid() -> u64 = get_current_pid_tgid;

    /// ID of the current thread's cgroup v2, the inode number of its
    /// directory.
    cgroup_id() -> u64 = get_current_cgroup_id;

    /// Number of the CPU that runs this program.
    cpu() -> u32 = get_smp_processor_id;

    /// A pseudo-random number. Do not use it as a key or a secret.
    random() -> u32 = get_prandom_u32;

    /// Monotonic nanoseconds since boot, excluding suspended time.
    monotonic_ns() -> u64 = ktime_get_ns;

    /// Nanoseconds since boot, including suspended time.
    boot_ns() -> u64 = ktime_get_boot_ns;

    /// Monotonic nanoseconds of the last timer tick. Faster to read than
    /// [`monotonic_ns`] and up to some milliseconds behind. Linux allows it
    /// in packet and socket programs, not in those that trace or in
    /// `syscall`.
    coarse_ns() -> u64 = ktime_get_coarse_ns;

    /// International atomic time in nanoseconds, a clock without leap
    /// seconds.
    tai_ns() -> u64 = ktime_get_tai_ns;

    /// Timer ticks since boot, from an arbitrary start.
    jiffies() -> u64 = jiffies64;
}
