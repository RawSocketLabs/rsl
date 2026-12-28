//! Arguments and results of traced functions, counters, iterator output and
//! infrared keys.

use core::ffi::c_void;

use super::{
    Context, FEntry, FExit, FSession, Infrared, Iterator, KProbe, KProbeSession, KRetProbe,
    ModifyReturn, PerfEvent, UProbe, UProbeSession, URetProbe,
};
use crate::Plain;
use crate::producer::helpers::{fill, size, status};
use crate::producer::maps::Slot;
use crate::producer::print::words;
use crate::producer::raw;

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
functions!(addresses FEntry FExit FSession ModifyReturn KProbe KRetProbe KProbeSession);
functions!(addresses UProbe URetProbe UProbeSession);

impl<Kind> Context<'_, Kind> {
    /// The context as the helpers declare it.
    #[inline(always)]
    pub(in crate::producer) const fn handle(&self) -> *mut c_void {
        self.pointer.cast_mut().cast()
    }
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
    #[allow(clippy::cast_ptr_alignment)]
    #[inline(always)]
    fn file(&self) -> *mut c_void {
        // SAFETY: The context starts with the address of a live
        // struct bpf_iter_meta, which starts with the address of the file.
        unsafe {
            let meta = self.as_ptr().cast::<*const *mut c_void>().read_volatile();
            meta.read_volatile()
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
