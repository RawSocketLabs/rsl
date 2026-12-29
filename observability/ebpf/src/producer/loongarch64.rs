//! Linux loongarch64 probe context. This describes the **observed** machine,
//! independently of the host on which the producer is compiled.
//!
//! For ordinary integer and pointer arguments, the first eight are in A0 to
//! A7. System calls, floating point, aggregates, variadic functions and
//! Rust's own ABI need different handling.

/// Read the actual sample period in counter units from a loongarch64 Linux
/// `bpf_perf_event_data` context. An adaptive frequency can change this
/// value between invocations. Use it to weight samples by counter units.
///
/// # Safety
///
/// The pointer must be the original, aligned loongarch64 perf event context
/// for this invocation. An ordinary probe has no sample period field.
#[inline]
#[must_use]
pub unsafe fn sample_period(context: *const u64) -> u64 {
    // SAFETY: The 45 words of `user_pt_regs` precede this u64 field.
    unsafe { context.add(45).read() }
}

/// Register slots in a loongarch64 Linux `struct user_pt_regs`, with which
/// `struct pt_regs` starts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Register {
    /// Always zero.
    Zero = 0,

    /// Return address at the entry of a function.
    Ra = 1,

    /// Thread pointer.
    Tp = 2,

    /// Stack pointer.
    Sp = 3,

    /// Argument 1 of an ordinary function, and its first result.
    A0 = 4,

    /// Argument 2 of an ordinary function.
    A1 = 5,

    /// Argument 3 of an ordinary function.
    A2 = 6,

    /// Argument 4 of an ordinary function.
    A3 = 7,

    /// Argument 5 of an ordinary function.
    A4 = 8,

    /// Argument 6 of an ordinary function.
    A5 = 9,

    /// Argument 7 of an ordinary function.
    A6 = 10,

    /// Argument 8 of an ordinary function.
    A7 = 11,

    /// Temporary register T0.
    T0 = 12,

    /// Temporary register T1.
    T1 = 13,

    /// Temporary register T2.
    T2 = 14,

    /// Temporary register T3.
    T3 = 15,

    /// Temporary register T4.
    T4 = 16,

    /// Temporary register T5.
    T5 = 17,

    /// Temporary register T6.
    T6 = 18,

    /// Temporary register T7.
    T7 = 19,

    /// Temporary register T8.
    T8 = 20,

    /// Reserved register R21.
    R21 = 21,

    /// Frame pointer.
    Fp = 22,

    /// Saved register S0.
    S0 = 23,

    /// Saved register S1.
    S1 = 24,

    /// Saved register S2.
    S2 = 25,

    /// Saved register S3.
    S3 = 26,

    /// Saved register S4.
    S4 = 27,

    /// Saved register S5.
    S5 = 28,

    /// Saved register S6.
    S6 = 29,

    /// Saved register S7.
    S7 = 30,

    /// Saved register S8.
    S8 = 31,

    /// First argument of a system call, which its result replaces in `A0`.
    OrigA0 = 32,

    /// Program counter.
    Era = 33,

    /// Address of a failed access to memory.
    BadV = 34,
}

impl Register {
    /// Read a native register. Use a compile-time selection in a BPF
    /// program so the verifier sees a constant context offset.
    ///
    /// # Safety
    ///
    /// `context` must be a live, aligned loongarch64 `pt_regs` with this slot
    /// initialized and readable, for example a matching uprobe context.
    #[inline]
    #[must_use]
    pub unsafe fn read(self, context: *const u64) -> u64 {
        // SAFETY: The caller guarantees the selected slot is readable.
        unsafe { context.add(self as usize).read() }
    }
}
