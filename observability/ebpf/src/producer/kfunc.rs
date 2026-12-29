//! Safe forms of functions that the kernel itself offers to programs. Any
//! other one can be declared in an `extern "C"` block and called.

use core::mem::MaybeUninit;
use core::ops::{ControlFlow, Range};
use core::ptr::NonNull;

use super::helpers::status;
use super::kernel::Field;
use super::{Argument, KernelPtr, raw};
use crate::Plain;

unsafe extern "C" {
    fn bpf_iter_num_new(state: *mut u64, start: i32, end: i32) -> i32;
    fn bpf_iter_num_next(state: *mut u64) -> *mut i32;
    fn bpf_iter_num_destroy(state: *mut u64);
    fn bpf_rcu_read_lock();
    fn bpf_rcu_read_unlock();
}

/// All 64 bits of an address or a number of a 32-bit kernel. Programs with
/// members of other sizes contain no such call, but the compiler still looks
/// at it, so the size cannot be an error here.
#[inline(always)]
fn widen<M: Plain>(half: u32) -> M {
    let mut all = MaybeUninit::<M>::zeroed();
    if const { size_of::<M>() == 8 } {
        // SAFETY: The value has 8 bytes of its own, at any alignment.
        unsafe { all.as_mut_ptr().cast::<u64>().write_unaligned(half.into()) };
    }

    // SAFETY: Any bytes are an M, and all of them are set.
    unsafe { all.assume_init() }
}

impl<T> KernelPtr<T> {
    /// Address of a member, for a value behind another address. To copy the
    /// member itself use [`Self::get`], which knows how wide a pointer is.
    #[inline(always)]
    #[must_use]
    pub fn at<M>(self, field: Field<M>) -> KernelPtr<M> {
        KernelPtr::from_address(self.address().wrapping_add(field.offset()))
    }

    /// Copy a member of the structure at this address, whatever the address.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error for an address that cannot
    /// be read now.
    #[inline(always)]
    pub fn get<M: Plain>(self, field: Field<M>) -> Result<M, i64> {
        if const { M::ADDRESS } && field.is_narrow() {
            let half = KernelPtr::<u32>::from_address(self.at(field).address());
            half.read().map(widen)
        } else {
            self.at(field).read()
        }
    }

    /// Read a member directly, without a call.
    ///
    /// The verifier allows this only while it knows which structure is behind
    /// the pointer: for a parameter of a program that attaches by type, such
    /// as `fentry` or `tp_btf`, for the result of a kernel function, and for a
    /// pointer that was loaded from such a structure. It refuses the program
    /// otherwise, and then [`Self::get`] is the way. Memory that has gone
    /// reads as zero.
    #[inline(always)]
    #[must_use]
    pub fn load<M: Argument + Plain>(self, field: Field<M>) -> M {
        let from = self.at(field).address() as *const M;

        // SAFETY: Any bytes are an M. The verifier refuses the program unless
        // the address is inside of a known structure, and the kernel turns a
        // fault into zero. A narrow member has only half the bytes.
        unsafe {
            if const { M::ADDRESS } && field.is_narrow() {
                widen(from.cast::<u32>().read_volatile())
            } else {
                from.read_volatile()
            }
        }
    }

    /// Change a member directly, without a call.
    ///
    /// The verifier allows this for few members and only in some programs, for
    /// example for `snd_cwnd` of a `tcp_sock` in a congestion algorithm.
    ///
    /// # Safety
    ///
    /// The pointer has to come from the kernel, as a parameter or as a
    /// result, and not from the address of a Rust value.
    #[inline(always)]
    pub unsafe fn store<M: Argument + Plain>(self, field: Field<M>, value: M) {
        let to = self.at(field).address() as *mut M;

        // SAFETY: No Rust reference exists to memory of the kernel, and the
        // verifier refuses the program unless this member can change. A
        // narrow member has only half the bytes, which hold all of its value.
        unsafe {
            if const { M::ADDRESS } && field.is_narrow() {
                let all = (&raw const value).cast::<u64>().read();
                to.cast::<u32>().write_volatile(all as u32);
            } else {
                to.write_volatile(value);
            }
        }
    }
}

/// Run a closure for each number of a range until it breaks. The verifier
/// follows the closure until nothing new can happen in it, so its work does
/// not grow with the range. Needs Linux 6.4.
///
/// Compared with [`repeat`](super::repeat), the closure is a part of the
/// program and not a function behind a call, so the verifier knows more about
/// the values that it uses.
///
/// ```ignore
/// each(0..8, |cpu| {
///     total += COUNTS.on(cpu);
///     ControlFlow::Continue(())
/// })?;
/// ```
///
/// # Errors
///
/// Returns the function's negative Linux error for more than 2²³ numbers or
/// a range that ends before it starts.
#[inline(always)]
pub fn each(range: Range<i32>, mut step: impl FnMut(i32) -> ControlFlow<()>) -> Result<(), i64> {
    let mut state = 0u64;
    let state = &raw mut state;

    // SAFETY: The state is one aligned word of stack that nothing else uses,
    // and each function gets it in the order that the kernel requires. A
    // failed start also has to be ended, and gives no numbers. The number
    // stays valid until the next one is asked for.
    unsafe {
        let started = bpf_iter_num_new(state, range.start, range.end);
        while let Some(number) = NonNull::new(bpf_iter_num_next(state)) {
            if step(number.read_volatile()).is_break() {
                break;
            }
        }
        bpf_iter_num_destroy(state);
        status(started.into())
    }
}

/// Keep what the kernel frees by RCU alive during a closure. Only a
/// `sleepable` program needs this, and it cannot sleep in the closure.
#[inline(always)]
pub fn rcu<R>(section: impl FnOnce() -> R) -> R {
    // SAFETY: The calls are a pair around code that cannot unwind.
    unsafe { bpf_rcu_read_lock() };
    let result = section();

    // SAFETY: The section was started above.
    unsafe { bpf_rcu_read_unlock() };
    result
}

/// This CPU's copy, for [`per_cpu!`](crate::per_cpu).
#[doc(hidden)]
#[inline(always)]
#[must_use]
pub fn this_cpu_copy(variable: *const u8) -> KernelPtr<u8> {
    // SAFETY: The verifier refuses anything but a per-CPU variable.
    KernelPtr::from_address(unsafe { raw::this_cpu_ptr(variable.cast()) } as u64)
}

/// The copy of any CPU, for [`per_cpu!`](crate::per_cpu).
#[doc(hidden)]
#[inline(always)]
#[must_use]
pub fn cpu_copy(variable: *const u8, cpu: u32) -> Option<KernelPtr<u8>> {
    // SAFETY: The verifier refuses anything but a per-CPU variable, and the
    // helper checks the number of the CPU.
    let copy = unsafe { raw::per_cpu_ptr(variable.cast(), cpu) };
    NonNull::new(copy).map(|copy| KernelPtr::from_address(copy.as_ptr() as u64))
}
