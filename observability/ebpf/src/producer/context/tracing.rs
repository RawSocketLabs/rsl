//! Arguments and results of traced functions, counters, iterator output and
//! infrared keys.

#[cfg(target_arch = "bpf")]
use core::arch::asm;
use core::ffi::c_void;

use super::{
    Context, FEntry, FExit, FSession, Infrared, Iterator, KProbe, KProbeSession, KRetProbe,
    ModifyReturn, PerfEvent, UProbe, UProbeSession, URetProbe,
};
use crate::Plain;
use crate::branch::Branch;
use crate::producer::helpers::{branches, fill, size, status};
use crate::producer::kernel::has_narrow_addresses;
use crate::producer::maps::Slot;
use crate::producer::memory::{KernelPtr, padded_argument};
use crate::producer::print::words;
use crate::producer::{arm, loongarch64, mips64, powerpc, powerpc64, raw, riscv64, s390x, x86_64};
use crate::{kernel_has, kernel_size};

unsafe extern "C" {
    fn bpf_session_is_return(context: *mut c_void) -> bool;
    fn bpf_session_cookie(context: *mut c_void) -> *mut u64;
}

macro_rules! functions {
    (arguments $($kind:ident)*) => {$(
        impl Context<'_, $kind> {
            /// Number of arguments of the traced function. One program can
            /// trace many functions.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            #[inline(always)]
            #[must_use]
            pub fn argument_count(&self) -> u32 {
                // SAFETY: The helper takes the live context.
                unsafe { raw::get_func_arg_cnt(self.handle()) as u32 }
            }

            /// Argument of the traced function by position, starting from
            /// zero, or `None` past the last. The verifier does not follow
            /// it as a pointer. Use [`KernelPtr`](crate::producer::KernelPtr).
            #[inline(always)]
            #[must_use]
            pub fn argument(&self, index: u32) -> Option<u64> {
                // SAFETY: The helper writes the word or fails.
                unsafe {
                    fill(|to, _| raw::get_func_arg(self.handle(), index, to.cast())).ok()
                }
            }
        }
    )*};
    (results $($kind:ident)*) => {$(
        impl Context<'_, $kind> {
            /// What the traced function returned. The value means nothing for
            /// a function without a result, and it is zero in the run of an
            /// `fsession` program before the function.
            #[inline(always)]
            #[must_use]
            pub fn result(&self) -> u64 {
                // SAFETY: The helper writes the word, and never fails in
                // these programs.
                unsafe {
                    fill(|to, _| raw::get_func_ret(self.handle(), to.cast())).unwrap_or(0)
                }
            }
        }
    )*};
    (called $($kind:ident)*) => {$(
        impl Context<'_, $kind> {
            /// Integer or pointer argument of the observed C function by
            /// position, starting from zero. Use a constant position.
            ///
            /// This is right only at the start of a function with the usual
            /// calling convention, and in the run of a session at the entry.
            /// The bits above a type narrower than 64 bits can be anything, so
            /// cast to the type of the parameter, as in `value as i32`. The
            /// value means nothing in an application of 32 bits.
            ///
            /// The kernel's type information tells the program which
            /// registers to read, so bind the object to the kernel with
            /// `Image::bind_for`.
            ///
            /// `None` for an argument that is not in a register, from the
            /// fifth on 32-bit ARM, from the sixth on s390x, from the seventh
            /// on x86-64 and from the ninth on arm64, loongarch64, mips64,
            /// riscv64 and both kinds of PowerPC, and on any other machine.
            /// On 32-bit processors a parameter of 64 bits takes two places,
            /// the first of which has an even position.
            #[inline(always)]
            #[must_use]
            pub fn argument(&self, index: u32) -> Option<u64> {
                argument(self.as_ptr(), index)
            }
        }
    )*};
    (returned $($kind:ident)*) => {$(
        impl Context<'_, $kind> {
            /// Integer or pointer that the observed C function returned.
            /// Bind the object to the kernel, as for `argument`.
            ///
            /// This is right only where the function returns, and means
            /// nothing for one without a result. Cast a narrower result to its
            /// type, as for an argument. `None` on another machine
            /// than x86-64, arm64, loongarch64, mips64, riscv64, s390x, 32-bit
            /// ARM or PowerPC. A 32-bit processor gives the first 32 bits.
            #[inline(always)]
            #[must_use]
            pub fn result(&self) -> Option<u64> {
                result(self.as_ptr())
            }
        }
    )*};
    (addresses $($kind:ident)*) => {$(
        impl Context<'_, $kind> {
            /// Address of the function that this program observes. Print a
            /// kernel function's name with `%pS`. Zero for a `kprobe` that is
            /// not at the start of a function.
            #[inline(always)]
            #[must_use]
            pub fn function_address(&self) -> u64 {
                // SAFETY: The helper takes the live context.
                unsafe { raw::get_func_ip(self.handle()) }
            }
        }
    )*};
    (sessions $($kind:ident)*) => {$(
        impl Context<'_, $kind> {
            /// Whether this run is the one at the return of the function.
            #[inline(always)]
            #[must_use]
            pub fn is_return(&self) -> bool {
                // SAFETY: The function takes the live context.
                unsafe { bpf_session_is_return(self.handle()) }
            }

            /// A word that the run at the return finds as the run at the entry
            /// left it. Each call of the function has its own, so this needs
            /// no map to measure how long it took.
            ///
            /// Always set it at the entry. Before that, Linux can have old
            /// data there, as it does for `kprobe_session`.
            #[inline(always)]
            #[must_use]
            pub fn shared(&self) -> Slot<u64> {
                // SAFETY: The word belongs to this call of the function while
                // the program runs, and any bytes are a number.
                unsafe { Slot::known(bpf_session_cookie(self.handle()).cast()) }
            }
        }
    )*};
}

functions!(sessions FSession KProbeSession UProbeSession);
functions!(arguments FEntry FExit FSession ModifyReturn);
functions!(results FExit FSession);
functions!(called KProbe KProbeSession UProbe UProbeSession);
functions!(returned KRetProbe KProbeSession URetProbe UProbeSession);
functions!(addresses FEntry FExit FSession ModifyReturn KProbe KRetProbe KProbeSession);
functions!(addresses UProbe URetProbe UProbeSession);

/// Whether the kernel saves the registers of x86-64.
macro_rules! on_x86_64 {
    () => {
        kernel_has!(pt_regs.r15)
    };
}

/// Whether the kernel saves the registers of arm64.
macro_rules! on_aarch64 {
    () => {
        kernel_has!(user_pt_regs.pstate)
    };
}

/// Whether the kernel saves the registers of s390x.
macro_rules! on_s390x {
    () => {
        kernel_has!(pt_regs.last_break)
    };
}

/// Whether the kernel saves the registers of riscv64. On 32-bit processors the
/// structure has the same members with half the size.
macro_rules! on_riscv64 {
    () => {
        kernel_has!(pt_regs.badaddr) && kernel_size!(pt_regs.badaddr) == 8
    };
}

/// Whether the kernel saves the registers of powerpc64. The 32-bit processors
/// lack this member.
macro_rules! on_powerpc64 {
    () => {
        kernel_has!(user_pt_regs.softe)
    };
}

/// Whether the kernel saves the registers of loongarch64. The 32-bit
/// processors have the same members with half the size.
macro_rules! on_loongarch64 {
    () => {
        kernel_has!(user_pt_regs.csr_era) && kernel_size!(user_pt_regs.csr_era) == 8
    };
}

/// Whether the kernel saves the registers of 32-bit ARM.
macro_rules! on_arm {
    () => {
        kernel_has!(pt_regs.uregs)
    };
}

/// Whether the kernel saves the registers of 32-bit `PowerPC`. The 64-bit
/// processors lack this member.
macro_rules! on_powerpc {
    () => {
        kernel_has!(user_pt_regs.mq)
    };
}

/// Whether the kernel saves the registers of MIPS64. The 32-bit processors
/// have the same members with half the size.
macro_rules! on_mips64 {
    () => {
        kernel_has!(pt_regs.cp0_epc) && kernel_size!(pt_regs.cp0_epc) == 8
    };
}

/// Read a word at a fixed place in the context. Rust could join such reads
/// from two branches into one at a computed place, which Linux refuses.
///
/// # Safety
///
/// The context must have an aligned word there.
#[cfg_attr(not(target_arch = "bpf"), allow(unused_variables))]
#[inline(always)]
unsafe fn word<const SLOT: usize>(context: *const u8) -> u64 {
    // SAFETY: The caller guarantees the word, and this only reads it.
    #[cfg(target_arch = "bpf")]
    unsafe {
        let value: u64;
        asm!(
            "{value} = *(u64 *)({context} + {offset})",
            value = out(reg) value,
            context = in(reg) context,
            offset = const SLOT * 8,
            options(nostack, readonly, preserves_flags),
        );
        value
    }
    #[cfg(not(target_arch = "bpf"))]
    0
}

/// Read a word of a 32-bit processor, like [`word`].
///
/// # Safety
///
/// The context must have an aligned word there.
#[cfg_attr(not(target_arch = "bpf"), allow(unused_variables))]
#[inline(always)]
unsafe fn half<const SLOT: usize>(context: *const u8) -> u64 {
    // SAFETY: The caller guarantees the word, and this only reads it.
    #[cfg(target_arch = "bpf")]
    unsafe {
        let value: u64;
        asm!(
            "{value} = *(u32 *)({context} + {offset})",
            value = out(reg) value,
            context = in(reg) context,
            offset = const SLOT * 4,
            options(nostack, readonly, preserves_flags),
        );
        value
    }
    #[cfg(not(target_arch = "bpf"))]
    0
}

/// Argument of the function whose start these registers show.
#[inline(always)]
fn argument(context: *const u8, index: u32) -> Option<u64> {
    // SAFETY: Each slot is inside the registers of the machine.
    unsafe {
        if on_x86_64!() {
            match index {
                0 => Some(word::<{ x86_64::Register::Rdi as usize }>(context)),
                1 => Some(word::<{ x86_64::Register::Rsi as usize }>(context)),
                2 => Some(word::<{ x86_64::Register::Rdx as usize }>(context)),
                3 => Some(word::<{ x86_64::Register::Rcx as usize }>(context)),
                4 => Some(word::<{ x86_64::Register::R8 as usize }>(context)),
                5 => Some(word::<{ x86_64::Register::R9 as usize }>(context)),
                _ => None,
            }
        } else if on_aarch64!() {
            match index {
                0 => Some(word::<0>(context)),
                1 => Some(word::<1>(context)),
                2 => Some(word::<2>(context)),
                3 => Some(word::<3>(context)),
                4 => Some(word::<4>(context)),
                5 => Some(word::<5>(context)),
                6 => Some(word::<6>(context)),
                7 => Some(word::<7>(context)),
                _ => None,
            }
        } else if on_s390x!() {
            // R2 to R6 are the registers with the numbers 5 to 9.
            match index {
                0 => Some(word::<5>(context)),
                1 => Some(word::<6>(context)),
                2 => Some(word::<7>(context)),
                3 => Some(word::<8>(context)),
                4 => Some(word::<9>(context)),
                _ => None,
            }
        } else if on_riscv64!() {
            // A0 to A7.
            match index {
                0 => Some(word::<10>(context)),
                1 => Some(word::<11>(context)),
                2 => Some(word::<12>(context)),
                3 => Some(word::<13>(context)),
                4 => Some(word::<14>(context)),
                5 => Some(word::<15>(context)),
                6 => Some(word::<16>(context)),
                7 => Some(word::<17>(context)),
                _ => None,
            }
        } else if on_powerpc64!() {
            // R3 to R10.
            match index {
                0 => Some(word::<3>(context)),
                1 => Some(word::<4>(context)),
                2 => Some(word::<5>(context)),
                3 => Some(word::<6>(context)),
                4 => Some(word::<7>(context)),
                5 => Some(word::<8>(context)),
                6 => Some(word::<9>(context)),
                7 => Some(word::<10>(context)),
                _ => None,
            }
        } else if on_loongarch64!() {
            // A0 to A7 are the registers with the numbers 4 to 11.
            match index {
                0 => Some(word::<4>(context)),
                1 => Some(word::<5>(context)),
                2 => Some(word::<6>(context)),
                3 => Some(word::<7>(context)),
                4 => Some(word::<8>(context)),
                5 => Some(word::<9>(context)),
                6 => Some(word::<10>(context)),
                7 => Some(word::<11>(context)),
                _ => None,
            }
        } else if on_mips64!() {
            // A0 to A7 are the registers with the numbers 4 to 11.
            match index {
                0 => Some(word::<4>(context)),
                1 => Some(word::<5>(context)),
                2 => Some(word::<6>(context)),
                3 => Some(word::<7>(context)),
                4 => Some(word::<8>(context)),
                5 => Some(word::<9>(context)),
                6 => Some(word::<10>(context)),
                7 => Some(word::<11>(context)),
                _ => None,
            }
        } else if on_arm!() {
            match index {
                0 => Some(half::<0>(context)),
                1 => Some(half::<1>(context)),
                2 => Some(half::<2>(context)),
                3 => Some(half::<3>(context)),
                _ => None,
            }
        } else if on_powerpc!() {
            // R3 to R10.
            match index {
                0 => Some(half::<3>(context)),
                1 => Some(half::<4>(context)),
                2 => Some(half::<5>(context)),
                3 => Some(half::<6>(context)),
                4 => Some(half::<7>(context)),
                5 => Some(half::<8>(context)),
                6 => Some(half::<9>(context)),
                7 => Some(half::<10>(context)),
                _ => None,
            }
        } else {
            None
        }
    }
}

/// Result of the function whose return these registers show.
#[inline(always)]
fn result(context: *const u8) -> Option<u64> {
    // SAFETY: Each slot is inside the registers of the machine.
    unsafe {
        if on_x86_64!() {
            Some(word::<{ x86_64::Register::Rax as usize }>(context))
        } else if on_aarch64!() {
            Some(word::<0>(context))
        } else if on_s390x!() {
            Some(word::<{ s390x::Register::R2 as usize }>(context))
        } else if on_riscv64!() {
            Some(word::<{ riscv64::Register::A0 as usize }>(context))
        } else if on_powerpc64!() {
            Some(word::<{ powerpc64::Register::R3 as usize }>(context))
        } else if on_loongarch64!() {
            Some(word::<{ loongarch64::Register::A0 as usize }>(context))
        } else if on_mips64!() {
            Some(word::<{ mips64::Register::V0 as usize }>(context))
        } else if on_arm!() {
            Some(half::<{ arm::Register::R0 as usize }>(context))
        } else if on_powerpc!() {
            Some(half::<{ powerpc::Register::R3 as usize }>(context))
        } else {
            None
        }
    }
}

impl<Kind> Context<'_, Kind> {
    /// The context as the helpers declare it.
    #[inline(always)]
    pub(in crate::producer) const fn handle(&self) -> *mut c_void {
        self.pointer.cast_mut().cast()
    }
}

/// Read a word of 64 bits after the registers of a perf event's context. The
/// registers take 9 to 45 such words, and on Octeon processors, with `mpl`,
/// some more. `None` on a machine whose registers are unknown.
macro_rules! after_registers {
    ($context:expr, $place:literal) => {
        if on_x86_64!() {
            Some(word::<{ 21 + $place }>($context))
        } else if on_aarch64!() {
            Some(word::<{ 34 + $place }>($context))
        } else if on_s390x!() {
            Some(word::<{ 19 + $place }>($context))
        } else if on_riscv64!() {
            Some(word::<{ 32 + $place }>($context))
        } else if on_powerpc64!() {
            Some(word::<{ 44 + $place }>($context))
        } else if on_loongarch64!() {
            Some(word::<{ 45 + $place }>($context))
        } else if on_mips64!() && !kernel_has!(pt_regs.mpl) {
            Some(word::<{ 38 + $place }>($context))
        } else if on_arm!() {
            Some(word::<{ 9 + $place }>($context))
        } else if on_powerpc!() {
            Some(word::<{ 22 + $place }>($context))
        } else {
            None
        }
    };
}

/// What a performance counter shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Reading {
    /// Events counted so far.
    pub value: u64,

    /// Nanoseconds for which the counter was enabled.
    pub enabled: u64,

    /// Nanoseconds for which it really counted. It is less than `enabled` if
    /// several events share the hardware.
    pub running: u64,
}

impl Context<'_, PerfEvent> {
    /// Weight of this sample in units of its counter. An adaptive frequency
    /// changes it between samples.
    ///
    /// The kernel's type information tells the program where to read, so bind
    /// the object with `Image::bind_for`. `None` on another machine than
    /// x86-64, arm64, loongarch64, mips64, riscv64, s390x, 32-bit ARM or
    /// `PowerPC`, and on Octeon processors.
    #[inline(always)]
    #[must_use]
    pub fn sample_period(&self) -> Option<u64> {
        // SAFETY: The period follows the registers.
        unsafe { after_registers!(self.as_ptr(), 0) }
    }

    /// Address of the instruction that the sample stopped at. In a precise
    /// sample, this is the instruction that caused it. In others, a hardware
    /// counter of user execution can stop a little later, in the kernel.
    ///
    /// Like [`sample_period`](Self::sample_period), this needs
    /// `Image::bind_for` and is `None` on machines that it does not know. It
    /// works on Octeon processors.
    #[inline(always)]
    #[must_use]
    pub fn ip(&self) -> Option<u64> {
        // SAFETY: Each place is the program counter among the registers of
        // that machine.
        unsafe {
            let context = self.as_ptr();
            if on_x86_64!() {
                Some(word::<16>(context))
            } else if on_aarch64!() {
                Some(word::<32>(context))
            } else if on_s390x!() {
                Some(word::<2>(context))
            } else if on_riscv64!() {
                Some(word::<0>(context))
            } else if on_powerpc64!() {
                Some(word::<32>(context))
            } else if on_loongarch64!() {
                Some(word::<33>(context))
            } else if on_mips64!() {
                Some(word::<37>(context))
            } else if on_arm!() {
                Some(half::<15>(context))
            } else if on_powerpc!() {
                Some(half::<32>(context))
            } else {
                None
            }
        }
    }

    /// Address that the sample is about. For a watchpoint this is the first one
    /// that it watches, whichever byte was used. For a page fault it is the one
    /// that was missing in memory. Zero for the other named counters.
    ///
    /// This has the same limits as [`sample_period`](Self::sample_period).
    #[inline(always)]
    #[must_use]
    pub fn address(&self) -> Option<u64> {
        // SAFETY: The address follows the period.
        unsafe { after_registers!(self.as_ptr(), 1) }
    }

    /// Copy the branches that the processor recorded before this sample, the
    /// newest first, and return how many there are. The places after them
    /// keep what they had.
    ///
    /// The host has to ask for them with `Sampling::branches`. Most
    /// processors keep up to 32, and some 64. Fewer places get the newest ones.
    /// More than about 20 do not fit on the program's stack, so let the event
    /// hold them:
    ///
    /// ```ignore
    /// let Some(mut event) = EVENTS.reserve() else {
    ///     return;
    /// };
    /// event.count = ctx.branches(&mut event.branches).unwrap_or(0);
    /// event.submit();
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a negative Linux error if the sample has no such record.
    #[inline(always)]
    pub fn branches<const N: usize>(&self, to: &mut [Branch; N]) -> Result<u32, i64> {
        // SAFETY: The helper takes the live context, and writes whole records
        // into the given bytes.
        unsafe {
            branches(to, |to, size| {
                raw::read_branch_records(self.handle(), to, size, 0)
            })
        }
    }

    /// Read the counter that caused this sample.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error.
    #[inline(always)]
    pub fn counter(&self) -> Result<Reading, i64> {
        // SAFETY: The helper writes the three words of
        // struct bpf_perf_event_value.
        let [value, enabled, running] = unsafe {
            fill::<[u64; 3]>(|to, size| raw::perf_prog_read_value(self.handle(), to, size))?
        };
        Ok(Reading {
            value,
            enabled,
            running,
        })
    }
}

impl Context<'_, Iterator> {
    /// The file that a reader of the iterator sees.
    #[allow(clippy::cast_ptr_alignment, clippy::cast_possible_truncation)]
    #[inline(always)]
    fn file(&self) -> *mut c_void {
        // SAFETY: The context starts with the address of a live
        // struct bpf_iter_meta, which starts with the address of the file. On
        // a 32-bit processor that address has half the bytes.
        unsafe {
            let meta: KernelPtr<*mut c_void> = padded_argument(self.as_ptr().cast(), 0);
            let meta = meta.address() as usize as *const *mut c_void;
            if has_narrow_addresses() {
                meta.cast::<u32>().read_volatile() as usize as *mut c_void
            } else {
                meta.read_volatile()
            }
        }
    }

    /// Write the bytes of a value for the reader.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error if the value did not fit.
    /// Then Linux runs the program again for the same object with an empty
    /// buffer. The reader gets the error `E2BIG` for an object that needs more
    /// than all of it, which is 32 KiB with pages of 4 KiB.
    #[inline(always)]
    pub fn write<T: Plain>(&self, value: &T) -> Result<(), i64> {
        // SAFETY: The helper takes the live file and reads the value.
        status(unsafe { raw::seq_write(self.file(), (&raw const *value).cast(), size::<T>()) })
    }

    /// What [`seq_print!`](crate::seq_print) calls.
    #[doc(hidden)]
    #[inline(always)]
    pub fn print<const F: usize, const N: usize>(
        &self,
        format: &'static [u8; F],
        arguments: &[u64; N],
    ) -> Result<(), i64> {
        let (data, bytes) = words(arguments);

        // SAFETY: The helper takes the live file and reads this many bytes of
        // both. It copies text without trusting its address.
        status(unsafe {
            raw::seq_printf(
                self.file(),
                format.as_ptr().cast(),
                size::<[u8; F]>(),
                data,
                bytes,
            )
        })
    }
}

impl Context<'_, Infrared> {
    /// Report that the last key is still pressed.
    #[inline(always)]
    pub fn repeat(&self) {
        // SAFETY: The helper takes the live context and always succeeds.
        unsafe { raw::rc_repeat(self.handle()) };
    }

    /// Report a key. `protocol` is a `RC_PROTO_*` constant and `toggle`
    /// changes when a remote control repeats a key that was released.
    #[inline(always)]
    pub fn key_down(&self, protocol: u32, scancode: u64, toggle: bool) {
        // SAFETY: The helper takes the live context and always succeeds.
        unsafe { raw::rc_keydown(self.handle(), protocol, scancode, toggle.into()) };
    }

    /// Report a movement of a pointer.
    #[inline(always)]
    pub fn move_pointer(&self, x: i32, y: i32) {
        // SAFETY: The helper takes the live context and always succeeds.
        unsafe { raw::rc_pointer_rel(self.handle(), x, y) };
    }
}
