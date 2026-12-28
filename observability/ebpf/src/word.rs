//! Integers that several programs and the host change at the same time.

#[cfg(target_arch = "bpf")]
use core::arch::asm;
#[cfg(not(target_arch = "bpf"))]
use core::sync::atomic::{self, Ordering};

#[cfg(any(target_arch = "bpf", target_has_atomic = "64"))]
use crate::ArenaPtr;
use crate::Plain;

pub(crate) mod sealed {
    /// Changes in one step, with one instruction on every target.
    pub trait Exchange: Sized {
        /// Store a value and return the one before.
        ///
        /// # Safety
        ///
        /// The pointer must be aligned and refer to a value that stays there
        /// during the call. All others change it in one step too.
        unsafe fn swap(pointer: *mut Self, value: Self) -> Self;

        /// Store a value if the place has the expected one. Returns what was
        /// there before.
        ///
        /// # Safety
        ///
        /// As for [`Self::swap`].
        unsafe fn exchange(pointer: *mut Self, expected: Self, value: Self) -> Self;
    }

    /// Sums in one step.
    pub trait Sum: Sized {
        /// Add without a result.
        ///
        /// # Safety
        ///
        /// As for [`Exchange::swap`].
        unsafe fn add(pointer: *mut Self, amount: Self);

        /// Add and return the value before.
        ///
        /// # Safety
        ///
        /// As for [`Exchange::swap`].
        unsafe fn fetch_add(pointer: *mut Self, amount: Self) -> Self;
    }
}

/// A value of 32 or 64 bits for which every combination of bits is valid, so
/// a read that races with a writer still yields a value: an [`Integer`] or an
/// [`ArenaPtr`].
///
/// A host has this for the widths that its processor can change in one step.
pub trait Word: Plain + PartialEq + sealed::Exchange {}

/// A [`Word`] that can be counted up.
pub trait Integer: Word + sealed::Sum {}

macro_rules! words {
    ($($bits:tt: $ty:ident $atomic:ident $width:literal $letter:literal $exchange:literal;)*) => {$(
        // The BPF target has no atomic types that change a value, so these
        // functions name the instructions. The registers are fixed because
        // the 32-bit forms have other names for them, which a template
        // cannot derive.
        #[cfg(any(target_arch = "bpf", target_has_atomic = $bits))]
        impl sealed::Exchange for $ty {
            #[inline(always)]
            unsafe fn swap(pointer: *mut Self, value: Self) -> Self {
                // SAFETY: The caller promises an aligned integer of this
                // width. The instruction changes only the named register.
                #[cfg(target_arch = "bpf")]
                unsafe {
                    let mut value = value as u64;
                    asm!(
                        concat!($letter, "2 = xchg", $exchange, "(r1 + 0, ", $letter, "2)"),
                        in("r1") pointer,
                        inout("r2") value,
                        options(nostack),
                    );
                    value as Self
                }

                // SAFETY: As above. All others use atomic access.
                #[cfg(not(target_arch = "bpf"))]
                unsafe {
                    atomic::$atomic::from_ptr(pointer.cast())
                        .swap(value.cast_to(), Ordering::SeqCst)
                        .cast_to()
                }
            }

            #[inline(always)]
            unsafe fn exchange(pointer: *mut Self, expected: Self, value: Self) -> Self {
                // SAFETY: As for `swap`.
                #[cfg(target_arch = "bpf")]
                unsafe {
                    let mut before = expected as u64;
                    asm!(
                        concat!(
                            $letter, "0 = cmpxchg", $exchange,
                            "(r1 + 0, ", $letter, "0, ", $letter, "2)"
                        ),
                        in("r1") pointer,
                        in("r2") value as u64,
                        inout("r0") before,
                        options(nostack),
                    );
                    before as Self
                }

                // SAFETY: As above.
                #[cfg(not(target_arch = "bpf"))]
                unsafe {
                    atomic::$atomic::from_ptr(pointer.cast())
                        .compare_exchange(
                            expected.cast_to(),
                            value.cast_to(),
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        )
                        .unwrap_or_else(core::convert::identity)
                        .cast_to()
                }
            }
        }

        #[cfg(any(target_arch = "bpf", target_has_atomic = $bits))]
        impl sealed::Sum for $ty {
            #[inline(always)]
            unsafe fn add(pointer: *mut Self, amount: Self) {
                // Every kernel knows this instruction. Those with a result
                // need Linux 5.12.
                //
                // SAFETY: The caller promises an aligned integer of this
                // width. The instruction changes no register.
                #[cfg(target_arch = "bpf")]
                unsafe {
                    asm!(
                        concat!("lock *(", $width, " *)({pointer} + 0) += {amount}"),
                        pointer = in(reg) pointer,
                        amount = in(reg) amount as u64,
                        options(nostack),
                    );
                }

                // SAFETY: As above.
                #[cfg(not(target_arch = "bpf"))]
                unsafe {
                    Self::fetch_add(pointer, amount);
                }
            }

            #[inline(always)]
            unsafe fn fetch_add(pointer: *mut Self, amount: Self) -> Self {
                // SAFETY: As for `swap`.
                #[cfg(target_arch = "bpf")]
                unsafe {
                    let mut value = amount as u64;
                    asm!(
                        concat!(
                            $letter, "2 = atomic_fetch_add((", $width, " *)(r1 + 0), ",
                            $letter, "2)"
                        ),
                        in("r1") pointer,
                        inout("r2") value,
                        options(nostack),
                    );
                    value as Self
                }

                // SAFETY: As above.
                #[cfg(not(target_arch = "bpf"))]
                unsafe {
                    atomic::$atomic::from_ptr(pointer.cast())
                        .fetch_add(amount.cast_to(), Ordering::SeqCst)
                        .cast_to()
                }
            }
        }

        #[cfg(any(target_arch = "bpf", target_has_atomic = $bits))]
        impl Word for $ty {}
        #[cfg(any(target_arch = "bpf", target_has_atomic = $bits))]
        impl Integer for $ty {}
    )*};
}

/// Change between integers of the same width.
#[cfg(not(target_arch = "bpf"))]
trait Cast<T> {
    fn cast_to(self) -> T;
}

#[cfg(not(target_arch = "bpf"))]
macro_rules! casts {
    ($($from:ident $to:ident)*) => {$(
        impl Cast<$to> for $from {
            #[inline(always)]
            fn cast_to(self) -> $to {
                <$to>::from_ne_bytes(self.to_ne_bytes())
            }
        }
    )*};
}

#[cfg(not(target_arch = "bpf"))]
casts!(u32 u32 i32 u32 u32 i32 u64 u64 i64 u64 u64 i64);

words! {
    "32": u32 AtomicU32 "u32" "w" "32_32";
    "32": i32 AtomicU32 "u32" "w" "32_32";
    "64": u64 AtomicU64 "u64" "r" "_64";
    "64": i64 AtomicU64 "u64" "r" "_64";
}

#[cfg(any(target_arch = "bpf", target_has_atomic = "64"))]
impl<T> sealed::Exchange for ArenaPtr<T> {
    #[inline]
    unsafe fn swap(pointer: *mut Self, value: Self) -> Self {
        // SAFETY: The pointer is a transparent wrapper around the integer.
        Self::from_address(unsafe { u64::swap(pointer.cast(), value.address()) })
    }

    #[inline]
    unsafe fn exchange(pointer: *mut Self, expected: Self, value: Self) -> Self {
        // SAFETY: As above.
        let before = unsafe { u64::exchange(pointer.cast(), expected.address(), value.address()) };
        Self::from_address(before)
    }
}

#[cfg(any(target_arch = "bpf", target_has_atomic = "64"))]
impl<T: 'static> Word for ArenaPtr<T> {}

#[cfg(test)]
mod tests {
    use super::{ArenaPtr, Integer, Word};

    fn exchanges<W: Word + core::fmt::Debug>(first: W, second: W) {
        let mut place = first;
        let place = &raw mut place;

        // SAFETY: The place is a local value that nothing else uses.
        unsafe {
            assert_eq!(W::swap(place, second), first);
            assert_eq!(W::exchange(place, first, first), second);
            assert_eq!(place.read(), second);
            assert_eq!(W::exchange(place, second, first), second);
            assert_eq!(place.read(), first);
        }
    }

    fn sums<W: Integer + core::fmt::Debug>(start: W, amount: W, sum: W) {
        let mut place = start;
        let place = &raw mut place;

        // SAFETY: As above.
        unsafe {
            assert_eq!(W::fetch_add(place, amount), start);
            assert_eq!(place.read(), sum);
        }
    }

    #[test]
    fn words_change_in_one_step_and_return_the_value_before() {
        exchanges(1u32, u32::MAX);
        exchanges(-1i32, i32::MIN);
        exchanges(1u64 << 40, u64::MAX);
        exchanges(-1i64, i64::MIN);
        exchanges(ArenaPtr::<u32>::null(), ArenaPtr::from_address(5 << 32 | 8));
        sums(u32::MAX, 2, 1);
        sums(3i32, -5, -2);
        sums(u64::MAX, 2, 1);
        sums(3i64, -5, -2);
    }
}
