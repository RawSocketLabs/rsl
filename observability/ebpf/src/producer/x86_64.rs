//! Linux x86-64 probe context. This describes the **observed** machine,
//! independently of the host on which the producer is compiled.
//!
//! For ordinary System V integer/pointer arguments, the first six slots
//! use RDI, RSI, RDX, RCX, R8 and R9. Syscall arguments and floating point,
//! aggregate, variadic and Rust-specific ABIs require different handling.

/// Read the actual sample period in counter units from an x86-64 Linux
/// `bpf_perf_event_data` context. An adaptive frequency can change this
/// value between invocations. Use it to weight samples by counter units.
///
/// # Safety
///
/// The pointer must be the original, aligned x86-64 perf event context
/// for this invocation. An ordinary probe has no sample period field.
#[inline]
#[must_use]
pub unsafe fn sample_period(context: *const u64) -> u64 {
    // SAFETY: The 21 native register slots precede this u64 field.
    unsafe { context.add(21).read() }
}

/// Register slots in an x86-64 Linux `struct pt_regs`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Register {
    /// General-purpose register R15.
    R15 = 0,

    /// General-purpose register R14.
    R14 = 1,

    /// General-purpose register R13.
    R13 = 2,

    /// General-purpose register R12.
    R12 = 3,

    /// Base pointer.
    Rbp = 4,

    /// General-purpose register RBX.
    Rbx = 5,

    /// General-purpose register R11.
    R11 = 6,

    /// General-purpose register R10.
    R10 = 7,

    /// Sixth integer argument.
    R9 = 8,

    /// Fifth integer argument.
    R8 = 9,

    /// Accumulator and first integer return value.
    Rax = 10,

    /// Fourth integer argument in an ordinary function.
    Rcx = 11,

    /// Third integer argument.
    Rdx = 12,

    /// Second integer argument.
    Rsi = 13,

    /// First integer argument.
    Rdi = 14,

    /// Original system call number or error code.
    OrigRax = 15,

    /// Instruction pointer.
    Rip = 16,

    /// Code segment.
    Cs = 17,

    /// CPU flags.
    Flags = 18,

    /// Stack pointer.
    Rsp = 19,

    /// Stack segment.
    Ss = 20,
}

impl Register {
    /// Read a native register. Use a compile-time selection in a BPF
    /// program so the verifier sees a constant context offset.
    ///
    /// # Safety
    ///
    /// `context` must be a live, aligned x86-64 `pt_regs` with this slot
    /// initialized and readable, for example a matching uprobe context.
    #[inline]
    #[must_use]
    pub unsafe fn read(self, context: *const u64) -> u64 {
        // SAFETY: The caller guarantees the selected slot is readable.
        unsafe { context.add(self as usize).read() }
    }
}
