//! Linux s390x probe context. This describes the **observed** machine,
//! independently of the host on which the producer is compiled.
//!
//! For ordinary integer and pointer arguments, the first five are in R2 to
//! R6 and the rest on the stack. System calls, floating point, aggregates,
//! variadic functions and Rust's own ABI need different handling.

/// Read the actual sample period in counter units from an s390x Linux
/// `bpf_perf_event_data` context. An adaptive frequency can change this
/// value between invocations. Use it to weight samples by counter units.
///
/// # Safety
///
/// The pointer must be the original, aligned s390x perf event context
/// for this invocation. An ordinary probe has no sample period field.
#[inline]
#[must_use]
pub unsafe fn sample_period(context: *const u64) -> u64 {
    // SAFETY: The 19 native register slots precede this u64 field.
    unsafe { context.add(19).read() }
}

/// Register slots in an s390x Linux `user_pt_regs`, with which
/// `struct pt_regs` starts. The first slot belongs to system calls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Register {
    /// First half of the program status word, with the condition code.
    PswMask = 1,

    /// Program counter, the second half of the program status word.
    PswAddress = 2,

    /// General-purpose register R0.
    R0 = 3,

    /// General-purpose register R1.
    R1 = 4,

    /// Argument 1 of an ordinary function, and its first result.
    R2 = 5,

    /// Argument 2 of an ordinary function.
    R3 = 6,

    /// Argument 3 of an ordinary function.
    R4 = 7,

    /// Argument 4 of an ordinary function.
    R5 = 8,

    /// Argument 5 of an ordinary function.
    R6 = 9,

    /// General-purpose register R7.
    R7 = 10,

    /// General-purpose register R8.
    R8 = 11,

    /// General-purpose register R9.
    R9 = 12,

    /// General-purpose register R10.
    R10 = 13,

    /// General-purpose register R11.
    R11 = 14,

    /// General-purpose register R12.
    R12 = 15,

    /// General-purpose register R13.
    R13 = 16,

    /// Return address at the entry of a function.
    R14 = 17,

    /// Stack pointer.
    R15 = 18,
}

impl Register {
    /// Read a native register. Use a compile-time selection in a BPF
    /// program so the verifier sees a constant context offset.
    ///
    /// # Safety
    ///
    /// `context` must be a live, aligned s390x `pt_regs` with this slot
    /// initialized and readable, for example a matching uprobe context.
    #[inline]
    #[must_use]
    pub unsafe fn read(self, context: *const u64) -> u64 {
        // SAFETY: The caller guarantees the selected slot is readable.
        unsafe { context.add(self as usize).read() }
    }
}
