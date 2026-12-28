//! Linux arm64 probe context. This describes the **observed** machine,
//! independently of the host on which the producer is compiled.
//!
//! For ordinary AAPCS64 integer and pointer arguments, the first eight are
//! in X0 to X7. System calls, floating point, aggregates, variadic functions
//! and Rust's own ABI need different handling.

/// Read the actual sample period in counter units from an arm64 Linux
/// `bpf_perf_event_data` context. An adaptive frequency can change this
/// value between invocations. Use it to weight samples by counter units.
///
/// # Safety
///
/// The pointer must be the original, aligned arm64 perf event context
/// for this invocation. An ordinary probe has no sample period field.
#[inline]
#[must_use]
pub unsafe fn sample_period(context: *const u64) -> u64 {
    // SAFETY: The 34 native register slots precede this u64 field.
    unsafe { context.add(34).read() }
}

/// Register slots in an arm64 Linux `struct user_pt_regs`, with which
/// `struct pt_regs` starts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Register {
    /// Argument 1 of an ordinary function, and its first result.
    X0 = 0,

    /// Argument 2 of an ordinary function, or the second half of a 128-bit result.
    X1 = 1,

    /// Argument 3 of an ordinary function.
    X2 = 2,

    /// Argument 4 of an ordinary function.
    X3 = 3,

    /// Argument 5 of an ordinary function.
    X4 = 4,

    /// Argument 6 of an ordinary function.
    X5 = 5,

    /// Argument 7 of an ordinary function.
    X6 = 6,

    /// Argument 8 of an ordinary function.
    X7 = 7,

    /// Address for a large result.
    X8 = 8,

    /// General-purpose register X9.
    X9 = 9,

    /// General-purpose register X10.
    X10 = 10,

    /// General-purpose register X11.
    X11 = 11,

    /// General-purpose register X12.
    X12 = 12,

    /// General-purpose register X13.
    X13 = 13,

    /// General-purpose register X14.
    X14 = 14,

    /// General-purpose register X15.
    X15 = 15,

    /// General-purpose register X16.
    X16 = 16,

    /// General-purpose register X17.
    X17 = 17,

    /// General-purpose register X18.
    X18 = 18,

    /// General-purpose register X19.
    X19 = 19,

    /// General-purpose register X20.
    X20 = 20,

    /// General-purpose register X21.
    X21 = 21,

    /// General-purpose register X22.
    X22 = 22,

    /// General-purpose register X23.
    X23 = 23,

    /// General-purpose register X24.
    X24 = 24,

    /// General-purpose register X25.
    X25 = 25,

    /// General-purpose register X26.
    X26 = 26,

    /// General-purpose register X27.
    X27 = 27,

    /// General-purpose register X28.
    X28 = 28,

    /// Frame pointer.
    X29 = 29,

    /// Link register, the return address at the entry of a function.
    X30 = 30,

    /// Stack pointer.
    Sp = 31,

    /// Program counter.
    Pc = 32,

    /// Processor state, with the condition flags.
    Pstate = 33,
}

impl Register {
    /// Read a native register. Use a compile-time selection in a BPF
    /// program so the verifier sees a constant context offset.
    ///
    /// # Safety
    ///
    /// `context` must be a live, aligned arm64 `pt_regs` with this slot
    /// initialized and readable, for example a matching uprobe context.
    #[inline]
    #[must_use]
    pub unsafe fn read(self, context: *const u64) -> u64 {
        // SAFETY: The caller guarantees the selected slot is readable.
        unsafe { context.add(self as usize).read() }
    }
}
