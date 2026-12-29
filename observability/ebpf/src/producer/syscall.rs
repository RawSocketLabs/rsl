//! What a system call returned.

use super::{KernelPtr, Long, mips64, raw, task};
use crate::{field, kernel_has, kernel_size};

/// The result of the system call that the current thread is about to leave,
/// with a negative error number on failure.
///
/// On powerpc64 and mips64 the parameter of a `syscall_exit` program does not
/// tell failure from success. It is the *positive* error number there, and a
/// separate register or bit says that it is an error. On powerpc64 this is so
/// for an application that enters Linux with the instruction `sc`. The newer
/// instruction `scv` has no such bit. Which one runs depends on the C library
/// and on the processor.
///
/// Pass the parameter through this function in a program that must run on
/// one of these. Elsewhere it returns the parameter unchanged, at no cost. This
/// includes 32-bit `PowerPC`, where an error is positive too, but Linux gives a
/// program a wrong thread:
///
/// ```ignore
/// #[syscall_exit(openat)]
/// fn opened(result: i64) {
///     let result = syscall_result(result);
///     // Use the result.
/// }
/// ```
///
/// Bind the object to the kernel with `Image::bind_for`. On powerpc64 and mips64
/// this needs a license that is compatible with the GPL.
#[inline(always)]
#[must_use]
pub fn syscall_result(result: i64) -> i64 {
    if kernel_has!(user_pt_regs.result) && kernel_size!(user_pt_regs.result) == 8 {
        // The width of an address, since binding also looks at this member for
        // 32-bit PowerPC.
        registers()
            .get(field!(user_pt_regs.result: Long))
            .map_or(result, |result| u64::from(result).cast_signed())
    } else if kernel_has!(pt_regs.cp0_epc) && kernel_size!(pt_regs.cp0_epc) == 8 {
        let failed = registers().address() + 8 * mips64::Register::A3 as u64;
        match KernelPtr::<u64>::from_address(failed).read() {
            Ok(1..) => -result,
            _ => result,
        }
    } else {
        result
    }
}

/// The registers with which the current thread entered Linux.
#[inline(always)]
fn registers() -> KernelPtr<u8> {
    // SAFETY: The helper gets the running thread.
    let registers = unsafe { raw::task_pt_regs(task::<u8>().address() as *mut _) };
    KernelPtr::from_address(registers.cast_unsigned())
}
