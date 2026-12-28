//! Event arguments, and the memory that some of them point at.

use core::fmt;
use core::marker::PhantomData;
#[cfg(any(target_arch = "bpf", doc))]
use core::ptr;

#[cfg(any(target_arch = "bpf", doc))]
use super::maps::Slot;
use crate::{ArenaPtr, Plain};

macro_rules! pointers {
    ($($(#[$doc:meta])* $name:ident)*) => {$(
        $(#[$doc])*
        #[repr(transparent)]
        pub struct $name<T> {
            /// Address as the kernel reported it.
            address: u64,

            /// The value behind the address is copied and never borrowed.
            target: PhantomData<fn() -> T>,
        }

        // A derive would also ask T for these.
        impl<T> Clone for $name<T> {
            fn clone(&self) -> Self {
                *self
            }
        }

        impl<T> Copy for $name<T> {}

        impl<T> PartialEq for $name<T> {
            fn eq(&self, other: &Self) -> bool {
                self.address == other.address
            }
        }

        impl<T> Eq for $name<T> {}

        impl<T> fmt::Debug for $name<T> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({:#x})"), self.address)
            }
        }

        // SAFETY: This is one integer. Using it as an address is a checked
        // copy by the kernel, which any value survives.
        unsafe impl<T: 'static> Plain for $name<T> {}

        impl<T> $name<T> {
            /// Treat a number as an address, such as the register of a probe
            /// or the address of the next element in an array. A wrong one
            /// makes the read fail or return other data.
            #[inline]
            #[must_use]
            pub const fn from_address(address: u64) -> Self {
                Self { address, target: PhantomData }
            }

            /// The address, zero for a null pointer.
            #[inline]
            #[must_use]
            pub const fn address(self) -> u64 {
                self.address
            }
        }
    )*};
}

pointers! {
    /// The address of a `T` in the memory of the current process, as passed
    /// to a system call.
    ///
    /// Reading copies the value. A pointer from a process can be anything,
    /// and another thread can change what it points at between your read and
    /// the kernel's own. Do not base a security decision on it.
    ///
    /// A pointer to a pointer works too: `argv` is a `UserPtr<UserPtr<u8>>`.
    UserPtr

    /// The address of a `T` in the kernel's own memory, as passed to one of
    /// its functions.
    ///
    /// Reading copies the value. `T` has to match the layout of the running
    /// kernel, which nothing checks here.
    KernelPtr
}

mod sealed {
    pub trait Sealed {}
}

/// A type that an entry function can take as a parameter: an integer up to
/// 64 bits, a `bool`, a [`UserPtr`], a [`KernelPtr`], an [`ArenaPtr`] or an
/// `Option<Slot<V>>`.
///
/// Linux gives a [`Slot`] to an iterator over the elements of a map: their keys,
/// which a program can only read, and their values, which it can also change.
/// It is `None` in the last call. Linux refuses to attach a program that reads
/// more than the map's keys or values have. Use a [`KernelPtr`] for a kernel
/// structure: the verifier checks each access through a slot, but it permits
/// some reads of such a structure, and refuses all others and plain numbers.
///
/// ```ignore
/// #[iter(bpf_map_elem)]
/// fn age(_: Context<Iterator>, _map: KernelPtr<u8>, _key: Option<Slot<u32>>, value: Option<Slot<u64>>) {
///     if let Some(value) = value {
///         value.add(1);
///     }
/// }
/// ```
///
/// Linux gives an [`ArenaPtr`] only to a function of a structure, such as
/// `set_cmask` of `sched_ext_ops_cid`, and that function has to use an arena.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be a parameter of this entry function",
    label = "not the type of an event argument",
    note = "use an integer, `bool`, `UserPtr<T>`, `KernelPtr<T>`, `ArenaPtr<T>` or `Option<Slot<V>>` for each argument of the event",
    note = "a context of the same family can only come first, with its type spelled `Context<…>`"
)]
pub trait Argument: sealed::Sealed {
    /// Convert the 64-bit slot that Linux stores each argument in.
    #[doc(hidden)]
    fn from_slot(slot: u64) -> Self;
}

macro_rules! integers {
    ($($ty:ty)*) => {$(
        impl sealed::Sealed for $ty {}
        impl Argument for $ty {
            // A narrow argument leaves the upper bits of its slot undefined.
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_possible_wrap,
                clippy::cast_lossless,
                trivial_numeric_casts
            )]
            #[inline]
            fn from_slot(slot: u64) -> Self {
                slot as $ty
            }
        }
    )*};
}

integers!(u8 u16 u32 u64 i8 i16 i32 i64);

impl sealed::Sealed for bool {}
impl Argument for bool {
    // Only the lowest byte of the slot is defined.
    #[inline]
    fn from_slot(slot: u64) -> Self {
        slot & 0xff != 0
    }
}

macro_rules! addresses {
    ($($name:ident)*) => {$(
        impl<T> sealed::Sealed for $name<T> {}
        impl<T> Argument for $name<T> {
            #[inline]
            fn from_slot(address: u64) -> Self {
                Self::from_address(address)
            }
        }
    )*};
}

addresses!(UserPtr KernelPtr);

#[cfg(any(target_arch = "bpf", doc))]
impl<V: Plain> sealed::Sealed for Option<Slot<V>> {}
#[cfg(any(target_arch = "bpf", doc))]
impl<V: Plain> Argument for Option<Slot<V>> {
    #[inline(always)]
    fn from_slot(address: u64) -> Self {
        // SAFETY: The verifier knows what the argument is, and checks each
        // access to it. Every value that it lets a program read is a valid
        // `V`, as that is `Plain`.
        unsafe { Slot::new(ptr::with_exposed_provenance_mut(address as usize)) }
    }
}

impl<T> sealed::Sealed for ArenaPtr<T> {}
impl<T> Argument for ArenaPtr<T> {
    // Linux passes only the low half of the address. This instruction adds
    // the half that all programs and processes share, and keeps a null.
    #[cfg_attr(not(target_arch = "bpf"), allow(unused_mut))]
    #[inline]
    fn from_slot(mut slot: u64) -> Self {
        // SAFETY: The instruction changes only this register, and does not
        // use memory.
        #[cfg(target_arch = "bpf")]
        unsafe {
            core::arch::asm!(
                "{slot} = addr_space_cast({slot}, 1, 0)",
                slot = inout(reg) slot,
                options(nostack, nomem, preserves_flags),
            );
        }
        Self::from_address(slot)
    }
}

/// Read one parameter of an entry function, for the attribute macros.
///
/// # Safety
///
/// `context` must be the live context of a family that stores arguments in
/// 64-bit slots. Linux refuses a program that reads past the event's record,
/// so a slot beyond the arguments can only yield a meaningless number.
#[doc(hidden)]
#[allow(clippy::cast_ptr_alignment)]
#[inline]
#[must_use]
pub unsafe fn argument<T: Argument>(context: *const u8, slot: usize) -> T {
    // SAFETY: The kernel aligns every slot. The volatile load keeps its full
    // width, since the verifier can refuse to read part of one.
    T::from_slot(unsafe { context.cast::<u64>().add(slot).read_volatile() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_come_from_whole_slots_and_drop_undefined_upper_bits() {
        let slots = [7u64, 0xdead_beef_ffff_fffe, u64::MAX - 1];
        let context = slots.as_ptr().cast();

        // SAFETY: Three aligned slots stand in for a kernel context.
        unsafe {
            assert_eq!(argument::<UserPtr<u8>>(context, 0).address(), 7);
            assert_eq!(argument::<i32>(context, 1), -2);
            assert_eq!(argument::<u16>(context, 1), 0xfffe);
            assert_eq!(argument::<i64>(context, 2), -2);
            assert!(argument::<bool>(context, 0));
        }
    }

    #[test]
    fn a_pointer_is_one_word_on_both_sides() {
        let pointer = KernelPtr::<UserPtr<u8>>::decode(&9u64.to_ne_bytes()).unwrap();
        assert_eq!(pointer.address(), 9);
    }
}
