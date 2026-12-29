//! Linux powerpc64 probe context. This describes the **observed** machine,
//! independently of the host on which the producer is compiled.
//!
//! For ordinary integer and pointer arguments, the first eight are in R3 to
//! R10. System calls, floating point, aggregates, variadic functions and
//! Rust's own ABI need different handling.

#[cfg(any(target_arch = "bpf", doc))]
use super::{KernelPtr, raw, task};
#[cfg(any(target_arch = "bpf", doc))]
use crate::{field, kernel_has};

/// Read the actual sample period in counter units from a powerpc64 Linux
/// `bpf_perf_event_data` context. An adaptive frequency can change this
/// value between invocations. Use it to weight samples by counter units.
///
/// # Safety
///
/// The pointer must be the original, aligned powerpc64 perf event context
/// for this invocation. An ordinary probe has no sample period field.
#[inline]
#[must_use]
pub unsafe fn sample_period(context: *const u64) -> u64 {
    // SAFETY: The 44 words of `user_pt_regs` precede this u64 field.
    unsafe { context.add(44).read() }
}

/// The result of the system call that the current thread is about to leave,
/// with a negative error number on failure.
///
/// On powerpc64 the parameter of a `syscall_exit` program does not tell
/// failure from success. For an application that enters Linux with the
/// instruction `sc`, it is the *positive* error number, and a separate bit
/// says that it is an error. The newer instruction `scv` has no such bit.
/// Which one runs depends on the C library and on the processor.
///
/// Pass the parameter through this function in a program that must run on
/// powerpc64. Elsewhere it returns the parameter unchanged, at no cost:
///
/// ```ignore
/// #[syscall_exit(openat)]
/// fn opened(result: i64) {
///     let result = powerpc64::syscall_result(result);
///     // Use the result.
/// }
/// ```
///
/// Bind the object to the kernel with `Image::bind_for`. On powerpc64 this
/// needs a license that is compatible with the GPL.
#[cfg(any(target_arch = "bpf", doc))]
#[inline(always)]
#[must_use]
pub fn syscall_result(result: i64) -> i64 {
    if !kernel_has!(user_pt_regs.result) {
        return result;
    }

    // SAFETY: The helper gets the running thread.
    let registers = unsafe { raw::task_pt_regs(task::<u8>().address() as *mut _) };
    let registers = KernelPtr::<u8>::from_address(registers.cast_unsigned());
    registers
        .get(field!(user_pt_regs.result: i64))
        .unwrap_or(result)
}

/// Register slots in a powerpc64 Linux `struct user_pt_regs`, with which
/// `struct pt_regs` starts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Register {
    /// General-purpose register R0.
    R0 = 0,

    /// Stack pointer.
    R1 = 1,

    /// Address of the table of contents.
    R2 = 2,

    /// Argument 1 of an ordinary function, and its first result.
    R3 = 3,

    /// Argument 2 of an ordinary function.
    R4 = 4,

    /// Argument 3 of an ordinary function.
    R5 = 5,

    /// Argument 4 of an ordinary function.
    R6 = 6,

    /// Argument 5 of an ordinary function.
    R7 = 7,

    /// Argument 6 of an ordinary function.
    R8 = 8,

    /// Argument 7 of an ordinary function.
    R9 = 9,

    /// Argument 8 of an ordinary function.
    R10 = 10,

    /// General-purpose register R11.
    R11 = 11,

    /// Address of the function at its outer entry point.
    R12 = 12,

    /// Thread pointer.
    R13 = 13,

    /// General-purpose register R14.
    R14 = 14,

    /// General-purpose register R15.
    R15 = 15,

    /// General-purpose register R16.
    R16 = 16,

    /// General-purpose register R17.
    R17 = 17,

    /// General-purpose register R18.
    R18 = 18,

    /// General-purpose register R19.
    R19 = 19,

    /// General-purpose register R20.
    R20 = 20,

    /// General-purpose register R21.
    R21 = 21,

    /// General-purpose register R22.
    R22 = 22,

    /// General-purpose register R23.
    R23 = 23,

    /// General-purpose register R24.
    R24 = 24,

    /// General-purpose register R25.
    R25 = 25,

    /// General-purpose register R26.
    R26 = 26,

    /// General-purpose register R27.
    R27 = 27,

    /// General-purpose register R28.
    R28 = 28,

    /// General-purpose register R29.
    R29 = 29,

    /// General-purpose register R30.
    R30 = 30,

    /// General-purpose register R31.
    R31 = 31,

    /// Program counter.
    Nip = 32,

    /// Machine state.
    Msr = 33,

    /// First argument of a system call, which its result replaces in `R3`.
    OrigR3 = 34,

    /// Count register, which also holds the target of an indirect call.
    Ctr = 35,

    /// Return address at the entry of a function.
    Link = 36,

    /// Carry and overflow bits.
    Xer = 37,

    /// Condition register.
    Ccr = 38,

    /// Whether the kernel lets interrupts through.
    Softe = 39,

    /// Number of the exception that saved these registers.
    Trap = 40,

    /// Address of a failed access to memory.
    Dar = 41,

    /// Cause of a failed access to memory.
    Dsisr = 42,

    /// Result of a system call.
    Result = 43,
}

impl Register {
    /// Read a native register. Use a compile-time selection in a BPF
    /// program so the verifier sees a constant context offset.
    ///
    /// # Safety
    ///
    /// `context` must be a live, aligned powerpc64 `pt_regs` with this slot
    /// initialized and readable, for example a matching uprobe context.
    #[inline]
    #[must_use]
    pub unsafe fn read(self, context: *const u64) -> u64 {
        // SAFETY: The caller guarantees the selected slot is readable.
        unsafe { context.add(self as usize).read() }
    }
}
