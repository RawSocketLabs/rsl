//! Linux 32-bit ARM probe context. This describes the **observed** machine,
//! independently of the host on which the producer is compiled.
//!
//! For arguments of at most 32 bits, the first four are in R0 to R3. One of 64
//! bits takes two registers, the first with an even number. System calls,
//! floating point, aggregates, variadic functions and Rust's own ABI need
//! different handling.

/// Read the actual sample period in counter units from a 32-bit ARM Linux
/// `bpf_perf_event_data` context. An adaptive frequency can change this
/// value between invocations. Use it to weight samples by counter units.
///
/// # Safety
///
/// The pointer must be the original, aligned 32-bit ARM perf event context
/// for this invocation. An ordinary probe has no sample period field.
#[allow(clippy::cast_ptr_alignment)]
#[inline]
#[must_use]
pub unsafe fn sample_period(context: *const u32) -> u64 {
    // SAFETY: The 18 words of `pt_regs` precede this u64 field.
    unsafe { context.add(18).cast::<u64>().read() }
}

/// Register slots in a 32-bit ARM Linux `struct pt_regs`, each of four bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Register {
    /// Argument 1 of an ordinary function, and its first result.
    R0 = 0,

    /// Argument 2 of an ordinary function.
    R1 = 1,

    /// Argument 3 of an ordinary function.
    R2 = 2,

    /// Argument 4 of an ordinary function.
    R3 = 3,

    /// General-purpose register R4.
    R4 = 4,

    /// General-purpose register R5.
    R5 = 5,

    /// General-purpose register R6.
    R6 = 6,

    /// General-purpose register R7.
    R7 = 7,

    /// General-purpose register R8.
    R8 = 8,

    /// General-purpose register R9.
    R9 = 9,

    /// General-purpose register R10.
    R10 = 10,

    /// Frame pointer of code in ARM state, R11.
    Fp = 11,

    /// Temporary register R12.
    Ip = 12,

    /// Stack pointer.
    Sp = 13,

    /// Return address at the entry of a function.
    Lr = 14,

    /// Program counter.
    Pc = 15,

    /// Processor state.
    Cpsr = 16,

    /// First argument of a system call, which its result replaces in `R0`.
    OrigR0 = 17,
}

impl Register {
    /// Read a native register. Use a compile-time selection in a BPF
    /// program so the verifier sees a constant context offset.
    ///
    /// # Safety
    ///
    /// `context` must be a live, aligned 32-bit ARM `pt_regs` with this slot
    /// initialized and readable, for example a matching uprobe context.
    #[inline]
    #[must_use]
    pub unsafe fn read(self, context: *const u32) -> u32 {
        // SAFETY: The caller guarantees the selected slot is readable.
        unsafe { context.add(self as usize).read() }
    }
}
