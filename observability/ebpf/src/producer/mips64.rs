//! Linux MIPS64 probe context. This describes the **observed** machine,
//! independently of the host on which the producer is compiled.
//!
//! For ordinary integer and pointer arguments of the N64 ABI, the first eight are
//! in A0 to A7. System calls, floating point, aggregates, variadic functions and
//! Rust's own ABI need different handling.

/// Read the actual sample period in counter units from a MIPS64 Linux
/// `bpf_perf_event_data` context. An adaptive frequency can change this
/// value between invocations. Use it to weight samples by counter units.
///
/// # Safety
///
/// The pointer must be the original, aligned MIPS64 perf event context
/// for this invocation. An ordinary probe has no sample period field, and
/// kernels for Octeon processors have it in another place.
#[inline]
#[must_use]
pub unsafe fn sample_period(context: *const u64) -> u64 {
    // SAFETY: The 38 words of `pt_regs` precede this u64 field.
    unsafe { context.add(38).read() }
}

/// Register slots in a MIPS64 Linux `struct pt_regs`, each of eight bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Register {
    /// Always zero.
    Zero = 0,

    /// Temporary register of the assembler.
    At = 1,

    /// First result of an ordinary function.
    V0 = 2,

    /// Second result of an ordinary function.
    V1 = 3,

    /// Argument 1 of an ordinary function.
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

    /// Saved register S0.
    S0 = 16,

    /// Saved register S1.
    S1 = 17,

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

    /// Temporary register T8.
    T8 = 24,

    /// Address of the function at its entry.
    T9 = 25,

    /// First register that belongs to Linux.
    K0 = 26,

    /// Second register that belongs to Linux.
    K1 = 27,

    /// Address of the global offset table.
    Gp = 28,

    /// Stack pointer.
    Sp = 29,

    /// Frame pointer.
    Fp = 30,

    /// Return address at the entry of a function.
    Ra = 31,

    /// Processor state.
    Status = 32,

    /// High half of a product, or a remainder.
    Hi = 33,

    /// Low half of a product, or a quotient.
    Lo = 34,

    /// Address of a failed access to memory.
    BadVAddr = 35,

    /// Reason for the exception that saved these registers.
    Cause = 36,

    /// Program counter.
    Epc = 37,
}

impl Register {
    /// Read a native register. Use a compile-time selection in a BPF
    /// program so the verifier sees a constant context offset.
    ///
    /// # Safety
    ///
    /// `context` must be a live, aligned MIPS64 `pt_regs` with this slot
    /// initialized and readable, for example a matching uprobe context.
    #[inline]
    #[must_use]
    pub unsafe fn read(self, context: *const u64) -> u64 {
        // SAFETY: The caller guarantees the selected slot is readable.
        unsafe { context.add(self as usize).read() }
    }
}
