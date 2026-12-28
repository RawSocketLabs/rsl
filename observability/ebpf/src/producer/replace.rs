//! What can cross between a function that another program may replace and
//! its caller. The kernel compares and checks these types by itself, so each
//! has a form that it knows.

#[cfg(target_arch = "bpf")]
use core::arch::asm;

use super::context::{Context, Family, Named, Verdict};
use super::{KernelPtr, UserPtr};
use crate::Plain;

mod sealed {
    pub trait Sealed {}
}

/// A type that a [`replaceable`](macro@super::replaceable) function or an
/// [`freplace`](macro@super::freplace) program can take as a parameter: an
/// integer, a `bool`, a [`UserPtr`], a [`KernelPtr`], a reference to a
/// [`Plain`] struct or a [`Context`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be a parameter of a function that crosses programs",
    label = "the kernel cannot check this type",
    note = "use an integer, `bool`, `UserPtr<T>`, `KernelPtr<T>`, `Context<…>` or a reference to a struct that is `Plain`"
)]
pub trait Shared: sealed::Sealed {
    /// The form that the kernel compares.
    #[doc(hidden)]
    type Raw: Copy;

    /// Convert before the call.
    #[doc(hidden)]
    fn send(self) -> Self::Raw;
}

/// The other half of [`Shared`], for a value that may borrow from the call.
#[doc(hidden)]
pub trait Received<'call>: Shared + Sized {
    /// Convert at the start of the function. `None` is a null pointer.
    ///
    /// # Safety
    ///
    /// A pointer that is not null must be valid for the whole call.
    unsafe fn receive(raw: &'call Self::Raw) -> Option<Self>;
}

/// A type that a [`replaceable`](macro@super::replaceable) function or an
/// [`freplace`](macro@super::freplace) program can return: nothing, an
/// integer, a `bool`, a [`UserPtr`], a [`KernelPtr`] or a [`Verdict`].
#[diagnostic::on_unimplemented(
    message = "a function that crosses programs cannot return `{Self}`",
    label = "the kernel cannot check this type",
    note = "return nothing, an integer, `bool`, `UserPtr<T>`, `KernelPtr<T>` or a `Verdict<…>`, and pass a `&mut` struct for more"
)]
pub trait Answer: sealed::Sealed {
    /// The form that the kernel compares. Its default is the answer to a
    /// null pointer.
    #[doc(hidden)]
    type Raw: Copy + Default;

    /// Convert at the end of the function.
    #[doc(hidden)]
    fn give(self) -> Self::Raw;

    /// Convert after the call.
    #[doc(hidden)]
    fn take(raw: Self::Raw) -> Self;
}

/// Hide an integer or address from the compiler, which must not conclude
/// anything from a function body that the kernel can exchange.
#[inline(always)]
fn hide(word: u64) -> u64 {
    // SAFETY: This passes a register on and runs no instruction.
    #[cfg(target_arch = "bpf")]
    unsafe {
        let mut word = word;
        asm!("/* {} */", inout(reg) word, options(nostack));
        word
    }
    #[cfg(not(target_arch = "bpf"))]
    word
}

/// As [`hide`], but keeps what the pointer may access.
#[inline(always)]
fn hide_pointer<T>(pointer: *const T) -> *const T {
    // SAFETY: This passes a register on and runs no instruction.
    #[cfg(target_arch = "bpf")]
    unsafe {
        let mut pointer = pointer;
        asm!("/* {} */", inout(reg) pointer, options(nostack));
        pointer
    }
    #[cfg(not(target_arch = "bpf"))]
    pointer
}

/// Keep a function that other programs can replace, and every call of it.
/// Without this LLVM removes calls of a function that does nothing, and
/// merges functions that do the same. The number differs for each function.
#[inline(always)]
pub fn exchangeable<const NAME: u64>() {
    // SAFETY: This runs no instruction.
    #[cfg(target_arch = "bpf")]
    unsafe {
        asm!("/* {} */", const NAME, options(nostack));
    }
}

macro_rules! integers {
    ($($ty:ty)*) => {$(
        impl sealed::Sealed for $ty {}

        impl Shared for $ty {
            type Raw = $ty;

            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_possible_wrap,
                clippy::cast_sign_loss,
                clippy::cast_lossless,
                trivial_numeric_casts
            )]
            #[inline(always)]
            fn send(self) -> $ty {
                hide(self as u64) as $ty
            }
        }

        impl Received<'_> for $ty {
            #[inline(always)]
            unsafe fn receive(raw: &$ty) -> Option<Self> {
                Some((*raw).send())
            }
        }

        impl Answer for $ty {
            type Raw = $ty;

            #[inline(always)]
            fn give(self) -> $ty {
                self.send()
            }

            // Linux does not compare the width of a result, but LLVM relies
            // on it.
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_possible_wrap,
                clippy::cast_sign_loss,
                clippy::cast_lossless,
                trivial_numeric_casts
            )]
            #[inline(always)]
            fn take(raw: $ty) -> Self {
                hide(raw as u64) as $ty
            }
        }
    )*};
}

integers!(u8 u16 u32 u64 i8 i16 i32 i64);

// Any byte can arrive from another program, so compare it.
impl sealed::Sealed for bool {}

impl Shared for bool {
    type Raw = u8;

    #[inline(always)]
    fn send(self) -> u8 {
        u8::from(self).send()
    }
}

impl Received<'_> for bool {
    #[inline(always)]
    unsafe fn receive(raw: &u8) -> Option<Self> {
        Some((*raw).send() != 0)
    }
}

impl Answer for bool {
    type Raw = u8;

    #[inline(always)]
    fn give(self) -> u8 {
        self.send()
    }

    #[inline(always)]
    fn take(raw: u8) -> Self {
        u8::take(raw) != 0
    }
}

macro_rules! addresses {
    ($($name:ident)*) => {$(
        impl<T> sealed::Sealed for $name<T> {}

        impl<T> Shared for $name<T> {
            type Raw = u64;

            #[inline(always)]
            fn send(self) -> u64 {
                hide(self.address())
            }
        }

        impl<T> Received<'_> for $name<T> {
            #[inline(always)]
            unsafe fn receive(raw: &u64) -> Option<Self> {
                Some(Self::from_address(hide(*raw)))
            }
        }

        impl<T> Answer for $name<T> {
            type Raw = u64;

            #[inline(always)]
            fn give(self) -> u64 {
                self.send()
            }

            #[inline(always)]
            fn take(raw: u64) -> Self {
                Self::from_address(raw)
            }
        }
    )*};
}

addresses!(UserPtr KernelPtr);

impl sealed::Sealed for () {}

impl Answer for () {
    type Raw = ();

    #[inline(always)]
    fn give(self) {}

    #[inline(always)]
    fn take((): ()) {}
}

impl<Kind> sealed::Sealed for Verdict<Kind> {}

impl<Kind> Answer for Verdict<Kind> {
    type Raw = i32;

    #[allow(clippy::cast_possible_wrap)]
    #[inline(always)]
    fn give(self) -> i32 {
        (self.code() as i32).send()
    }

    #[allow(clippy::cast_sign_loss)]
    #[inline(always)]
    fn take(raw: i32) -> Self {
        Self::from_code(i32::take(raw) as u32)
    }
}

impl<T: Plain> sealed::Sealed for &T {}

impl<T: Plain> Shared for &T {
    type Raw = *const T;

    #[inline(always)]
    fn send(self) -> *const T {
        hide_pointer(self)
    }
}

impl<'call, T: Plain> Received<'call> for &'call T {
    #[inline(always)]
    unsafe fn receive(raw: &'call *const T) -> Option<Self> {
        // SAFETY: The caller promises a valid pointer or null.
        unsafe { hide_pointer(*raw).as_ref() }
    }
}

impl<T: Plain> sealed::Sealed for &mut T {}

impl<T: Plain> Shared for &mut T {
    type Raw = *mut T;

    #[inline(always)]
    fn send(self) -> *mut T {
        hide_pointer(self).cast_mut()
    }
}

impl<'call, T: Plain> Received<'call> for &'call mut T {
    #[inline(always)]
    unsafe fn receive(raw: &'call *mut T) -> Option<Self> {
        // SAFETY: The caller promises a valid pointer or null. The reference
        // that it was made from is not used during the call.
        unsafe { hide_pointer(*raw).cast_mut().as_mut() }
    }
}

impl<Kind> sealed::Sealed for Context<'_, Kind> {}

impl<Kind: Family<Raw: Named>> Shared for Context<'_, Kind> {
    type Raw = *const Kind::Raw;

    #[inline(always)]
    fn send(self) -> *const Kind::Raw {
        hide_pointer(self.as_ptr()).cast()
    }
}

impl<'call, Kind: Family<Raw: Named>> Received<'call> for Context<'call, Kind> {
    #[inline(always)]
    unsafe fn receive(raw: &'call *const Kind::Raw) -> Option<Self> {
        // LLVM passes nothing for a parameter that this function ignores, but
        // a replacement may use it. The other types are hidden already.
        hide_pointer(*raw);

        // SAFETY: Both are thin pointers. The verifier accepts nothing but
        // the context of the running program for a structure of this name.
        Some(unsafe { Self::from_raw(&*(&raw const *raw).cast()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::producer::context::Xdp;

    fn again<T: Answer>(value: T) -> T {
        T::take(value.give())
    }

    #[test]
    fn values_survive_the_trip_and_null_does_not_arrive() {
        assert_eq!(again(-3i16), -3);
        assert!(again(true));
        assert_eq!(again(KernelPtr::<u8>::from_address(9)).address(), 9);
        assert_eq!(again(Verdict::<Xdp>::from_code(u32::MAX)).code(), u32::MAX);

        // SAFETY: Each pointer comes from a live value or is null.
        unsafe {
            // Another compiler can leave any byte behind a `bool`.
            assert_eq!(bool::receive(&2), Some(true));
            let mut value = 5u32;
            let raw = (&mut value).send();
            *<&mut u32>::receive(&raw).unwrap() += 1;
            assert_eq!(<&u32>::receive(&(&raw const value)), Some(&6));
            assert_eq!(<&u32>::receive(&core::ptr::null()), None);
            assert_eq!(<&mut u32>::receive(&core::ptr::null_mut()), None);
        }
    }

    #[test]
    fn a_context_arrives_at_the_same_address() {
        let record = [0u32; 6];
        let pointer = record.as_ptr().cast::<u8>();

        // SAFETY: Nothing reads the record.
        let context = unsafe { Context::<Xdp>::from_raw(&pointer) };
        let raw = context.send();
        let again = unsafe { Context::<Xdp>::receive(&raw) }.unwrap();
        assert_eq!(again.as_ptr(), pointer);
    }
}
