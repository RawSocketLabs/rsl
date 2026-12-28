//! Addresses inside an arena, the memory that programs and the host share.
//!
//! An arena is a map without keys: up to almost 4 GiB of pages that get
//! memory when someone needs it. Programs reach it with `producer::Arena` and
//! the host with `loader::Arena`. An [`ArenaPtr`] means the same place on both
//! sides, so either one can build a list or a tree and the other can follow
//! it:
//!
//! ```
//! use rsl_ebpf::{ArenaPtr, Plain};
//!
//! /// What the arena starts with.
//! #[derive(Clone, Copy, Plain)]
//! #[repr(C)]
//! struct Root {
//!     first: ArenaPtr<Node>,
//!     count: u64,
//! }
//!
//! #[derive(Clone, Copy, Plain)]
//! #[repr(C)]
//! struct Node {
//!     next: ArenaPtr<Node>,
//!     value: u64,
//! }
//! ```

use core::fmt;
use core::marker::PhantomData;

use crate::Plain;

/// `BPF_MAP_TYPE_ARENA`.
#[cfg(any(feature = "elf", feature = "bindings"))]
pub(crate) const ARENA: u32 = 33;

/// Distance of the first page from a multiple of 4 GiB. The loader chooses
/// such an address for every arena. A program sees only the low 32 bits of
/// one, so this is where it finds the root, and zero never is a valid place.
pub(crate) const ROOT: u32 = 0x1_0000;

/// Most bytes in an arena: it ends before the next multiple of 4 GiB.
pub(crate) const LIMIT: u64 = (1 << 32) - ROOT as u64;

/// The place of a `T` in an arena.
///
/// This is only a number. The arena checks it whenever you use it, so a
/// pointer that is null, that a program calculated wrong or that belongs to
/// something else is no danger. What is there does not have to be a `T`, but
/// any bytes are one.
///
/// Store it in an arena, or send it through any other map.
#[repr(transparent)]
pub struct ArenaPtr<T> {
    /// Address in the memory of every process that opened the arena.
    address: u64,

    /// The value behind the address is copied and never borrowed.
    target: PhantomData<fn() -> T>,
}

// A derive would also ask T for these.
impl<T> Clone for ArenaPtr<T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for ArenaPtr<T> {}

impl<T> Default for ArenaPtr<T> {
    #[inline]
    fn default() -> Self {
        Self::null()
    }
}

impl<T> PartialEq for ArenaPtr<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.address == other.address
    }
}

impl<T> Eq for ArenaPtr<T> {}

impl<T> fmt::Debug for ArenaPtr<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ArenaPtr({:#x})", self.address)
    }
}

// SAFETY: This is one integer. An arena checks it before each use.
unsafe impl<T: 'static> Plain for ArenaPtr<T> {}

impl<T> ArenaPtr<T> {
    /// A pointer to nothing, for the end of a list.
    #[inline]
    #[must_use]
    pub const fn null() -> Self {
        Self::from_address(0)
    }

    /// Whether this is [`Self::null`].
    #[inline]
    #[must_use]
    pub const fn is_null(self) -> bool {
        self.address == 0
    }

    /// Treat a number as an address in an arena.
    #[inline]
    #[must_use]
    pub const fn from_address(address: u64) -> Self {
        Self {
            address,
            target: PhantomData,
        }
    }

    /// The address, zero for a null pointer.
    #[inline]
    #[must_use]
    pub const fn address(self) -> u64 {
        self.address
    }

    /// The place `count` values further on, as in an array of them.
    #[inline]
    #[must_use]
    pub const fn add(self, count: u64) -> Self {
        self.byte_add(count.wrapping_mul(size_of::<T>() as u64))
    }

    /// The place `bytes` further on. With `core::mem::offset_of!` and
    /// [`Self::cast`] this leads to a member of a struct.
    #[inline]
    #[must_use]
    pub const fn byte_add(self, bytes: u64) -> Self {
        Self::from_address(self.address.wrapping_add(bytes))
    }

    /// The same place, for a value of another type.
    #[inline]
    #[must_use]
    pub const fn cast<U>(self) -> ArenaPtr<U> {
        ArenaPtr::from_address(self.address)
    }
}

#[cfg(test)]
mod tests {
    use super::ArenaPtr;
    use crate::Plain;

    #[test]
    fn pointers_step_by_values_and_by_bytes() {
        let start = ArenaPtr::<[u32; 3]>::from_address(1 << 32 | 0x1_0000);
        assert_eq!(start.add(2).address(), start.address() + 24);
        assert_eq!(
            start.byte_add(4).cast::<u32>().address(),
            start.address() + 4
        );
        assert!(ArenaPtr::<u8>::default().is_null() && !start.is_null());
        assert_eq!(start.as_bytes(), start.address().to_ne_bytes());
    }
}
