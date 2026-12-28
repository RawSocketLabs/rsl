//! Linux riscv64 probe context. This describes the **observed** machine,
//! independently of the host on which the producer is compiled.
//!
//! For ordinary integer and pointer arguments, the first eight are in A0 to
//! A7. System calls, floating point, aggregates, variadic functions and
//! Rust's own ABI need different handling.

/// Read the actual sample period in counter units from a riscv64 Linux
/// `bpf_perf_event_data` context. An adaptive frequency can change this
/// value between invocations. Use it to weight samples by counter units.
///
/// # Safety
///
/// The pointer must be the original, aligned riscv64 perf event context
/// for this invocation. An ordinary probe has no sample period field.
#[inline]
#[must_use]
pub unsafe fn sample_period(context: *const u64) -> u64 {
    // SAFETY: The 32 native register slots precede this u64 field.
    unsafe { context.add(32).read() }
}

/// Register slots in a riscv64 Linux `struct user_regs_struct`, with which
/// `struct pt_regs` starts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Register {
    /// Program counter.
    Pc = 0,

    /// Return address at the entry of a function.
    Ra = 1,

    /// Stack pointer.
    Sp = 2,

    /// Global pointer.
    Gp = 3,

    /// Thread pointer.
    Tp = 4,

    /// Temporary register T0.
    T0 = 5,

    /// Temporary register T1.
    T1 = 6,

    /// Temporary register T2.
    T2 = 7,

    /// Saved register S0, the frame pointer where a function keeps one.
    S0 = 8,

    /// Saved register S1.
    S1 = 9,

    /// Argument 1 of an ordinary function, and its first result.
    A0 = 10,

    /// Argument 2 of an ordinary function, or the second half of a 128-bit result.
    A1 = 11,

    /// Argument 3 of an ordinary function.
    A2 = 12,

    /// Argument 4 of an ordinary function.
    A3 = 13,

    /// Argument 5 of an ordinary function.
    A4 = 14,

    /// Argument 6 of an ordinary function.
    A5 = 15,

    /// Argument 7 of an ordinary function.
    A6 = 16,

    /// Argument 8 of an ordinary function.
    A7 = 17,

    /// Saved register S2.
    S2 = 18,

    /// Saved register S3.
    S3 = 19,

    /// Saved register S4.
    S4 = 20,

    /// Saved register S5.
    S5 = 21,

    /// Saved register S6.
    S6 = 22,

    /// Saved register S7.
    S7 = 23,

    /// Saved register S8.
    S8 = 24,

    /// Saved register S9.
    S9 = 25,

    /// Saved register S10.
    S10 = 26,

    /// Saved register S11.
    S11 = 27,

    /// Temporary register T3.
    T3 = 28,

    /// Temporary register T4.
    T4 = 29,

    /// Temporary register T5.
    T5 = 30,

    /// Temporary register T6.
    T6 = 31,
}

impl Register {
    /// Read a native register. Use a compile-time selection in a BPF
    /// program so the verifier sees a constant context offset.
    ///
    /// # Safety
    ///
    /// `context` must be a live, aligned riscv64 `pt_regs` with this slot
    /// initialized and readable, for example a matching uprobe context.
    #[inline]
    #[must_use]
    pub unsafe fn read(self, context: *const u64) -> u64 {
        // SAFETY: The caller guarantees the selected slot is readable.
        unsafe { context.add(self as usize).read() }
    }
}
