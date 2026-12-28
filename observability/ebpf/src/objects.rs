//! Objects that a program allocates, and pointers to objects of the kernel,
//! kept in maps, lists and trees.
//!
//! An [`Owned`] value is memory from the kernel with a struct of yours in it.
//! It is freed when it goes out of scope, unless it moved into a [`List`], a
//! [`Tree`] or a [`Kept`] pointer before. Those are parts of a map value, or
//! of another object, and live longer than one run of the program.
//!
//! ```
//! use rsl_ebpf::{Kept, List, ListNode, Plain, SpinLock, Task};
//!
//! #[derive(Clone, Copy, Default, Plain)]
//! #[repr(C)]
//! struct Job {
//!     node: ListNode,
//!     cost: u64,
//! }
//!
//! #[derive(Clone, Copy, Default, Plain)]
//! #[repr(C)]
//! struct Backlog {
//!     jobs: List<Job>,
//!     worker: Kept<Task>,
//!     waiting: u32,
//!     lock: SpinLock,
//! }
//! ```
//!
//! The host can use the same structs, and reads zeros in the place of each
//! such part. As with [`crate::fields`], a value of these types is only a
//! placeholder, and `Slot::parts` of the producer finds the real one.

use core::fmt;
use core::marker::PhantomData;
use core::ptr::NonNull;

use crate::Plain;
use crate::fields::{FieldKind, Fields, Name, places};

/// Something with an owner that Linux can keep for a program: a counted
/// reference to an object of the kernel, or memory of the program.
///
/// [`Task`], [`Cgroup`], [`Owned`] and [`PerCpu`] are such owners. You can add
/// one for another type of the kernel that has a function to release it, for
/// example `bpf_cpumask`. A program also needs `producer::Held` for it.
pub trait Owner: Sized + 'static {
    /// The type behind the pointer.
    const TARGET: Name;

    /// Whether each CPU has its own copy.
    #[doc(hidden)]
    const PER_CPU: bool = false;
}

/// A task that cannot be freed while the program holds it.
#[must_use = "dropping a task releases it"]
pub struct Task(#[allow(dead_code, reason = "only a program has one")] pub(crate) NonNull<u8>);

impl Owner for Task {
    const TARGET: Name = Name::kernel("task_struct");
}

/// A cgroup that cannot be freed while the program holds it.
#[must_use = "dropping a cgroup releases it"]
pub struct Cgroup(#[allow(dead_code, reason = "only a program has one")] pub(crate) NonNull<u8>);

impl Owner for Cgroup {
    const TARGET: Name = Name::kernel("cgroup");
}

/// Memory from the kernel with a `T` in it, freed when it is dropped. Needs
/// Linux 6.2.
///
/// `T` is a struct with `#[derive(Plain)]`. With a [`RefCount`] in it the same
/// object can have several owners, and the last one frees it.
#[must_use = "dropping the only owner of an object frees it"]
#[repr(transparent)]
pub struct Owned<T>(#[allow(dead_code, reason = "only a program has one")] pub(crate) NonNull<T>);

impl<T: Plain> Owner for Owned<T> {
    const TARGET: Name = T::NAME;
}

/// Memory from the kernel with one `T` for each CPU, freed when it is dropped.
/// Needs Linux 6.7.
///
/// `T` is a struct with `#[derive(Plain)]` of up to 512 bytes, without parts
/// that belong to Linux.
#[must_use = "dropping the memory frees it"]
#[repr(transparent)]
pub struct PerCpu<T>(#[allow(dead_code, reason = "only a program has one")] pub(crate) NonNull<T>);

impl<T: Plain> Owner for PerCpu<T> {
    const TARGET: Name = T::NAME;
    const PER_CPU: bool = true;
}

/// Makes an object an element of a [`List`]. Needs Linux 6.6.
#[derive(Clone, Copy, Debug, Default)]
#[repr(transparent)]
pub struct ListNode([u64; 3]);

/// Makes an object an element of a [`Tree`]. Needs Linux 6.6.
#[derive(Clone, Copy, Debug, Default)]
#[repr(transparent)]
pub struct TreeNode([u64; 4]);

/// Lets an object have several owners. Needs Linux 6.6.
///
/// An object needs one to be in a list and in a tree at the same time.
#[derive(Clone, Copy, Debug, Default)]
#[repr(transparent)]
pub struct RefCount(u32);

places! {
    ListNode: "a node", [0; 3];
    TreeNode: "a node", [0; 4];
    RefCount: "the number of owners", 0;
}

macro_rules! holders {
    ($($(#[$doc:meta])* $name:ident<$param:ident $(, const $node:ident)?>
        [$($bound:tt)*] = $words:literal, $what:literal, $fields:expr;)*) => {$(
        $(#[$doc])*
        #[repr(transparent)]
        pub struct $name<$param $(, const $node: usize = { usize::MAX })?>(
            #[allow(dead_code, reason = "only Linux reads it, at its place in a map")]
            [u64; $words],
            PhantomData<fn() -> $param>,
        );

        impl<$param $(, const $node: usize)?> $name<$param $(, $node)?> {
            #[doc = concat!("A place for ", $what, ".")]
            #[must_use]
            pub const fn new() -> Self {
                Self([0; $words], PhantomData)
            }
        }

        impl<$param $(, const $node: usize)?> Clone for $name<$param $(, $node)?> {
            #[inline]
            fn clone(&self) -> Self {
                *self
            }
        }

        impl<$param $(, const $node: usize)?> Copy for $name<$param $(, $node)?> {}

        impl<$param $(, const $node: usize)?> Default for $name<$param $(, $node)?> {
            #[inline]
            fn default() -> Self {
                Self::new()
            }
        }

        impl<$param $(, const $node: usize)?> fmt::Debug for $name<$param $(, $node)?> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(stringify!($name))
            }
        }

        // SAFETY: The type is integers and a marker without size.
        unsafe impl<$param: $($bound)* $(, const $node: usize)?> Plain for $name<$param $(, $node)?> {
            const FIELDS: Fields = $fields;

            #[inline(always)]
            unsafe fn fill(_: *mut Self, _: &Self) {}
        }
    )*};
}

/// The node that a root names, for its record.
#[allow(
    clippy::cast_possible_truncation,
    reason = "checked, or meant to be the largest"
)]
const fn chosen(node: usize) -> u32 {
    assert!(node == usize::MAX || node < u32::MAX as usize);
    node as u32
}

holders! {
    /// Objects one after the other, each with a [`ListNode`]. Needs Linux 6.6.
    ///
    /// The value around it must have a [`SpinLock`](crate::SpinLock), which a
    /// program holds to use the list. The value can be in a hash map, in an array, or itself in an
    /// object.
    ///
    /// If `T` has several nodes, name the one to use:
    /// `List<Job, { offset_of!(Job, by_owner) }>`.
    ///
    /// A `HashMap` allocates its entries ahead, and Linux 7.3 does not empty
    /// the lists and trees of an entry that is deleted. The next entry in that
    /// memory starts with what is left there, so take the objects out first.
    List<T, const NODE>[Plain] = 2, "a list",
        Fields::to(FieldKind::List, T::NAME, chosen(NODE));

    /// Objects in an order that the program defines, each with a [`TreeNode`].
    /// Needs Linux 6.6. The rules are those of a [`List`].
    Tree<T, const NODE>[Plain] = 2, "a tree",
        Fields::to(FieldKind::Tree, T::NAME, chosen(NODE));

    /// A pointer that owns what it points to, or null. Linux releases the
    /// object when it frees the memory around it. That can be as late as the
    /// end of the map: a deleted entry of a `HashMap` keeps its pointers for
    /// the next entry in the same memory. Take them out before you delete it.
    ///
    /// Needs Linux 6.4, 6.7 for a [`PerCpu`] object, and 6.12 as a part of an
    /// object.
    ///
    /// ```
    /// use rsl_ebpf::{Kept, Owned, Plain, Task};
    ///
    /// #[derive(Clone, Copy, Plain)]
    /// #[repr(C)]
    /// struct Buffer {
    ///     bytes: [u8; 256],
    /// }
    ///
    /// #[derive(Clone, Copy, Plain)]
    /// #[repr(C)]
    /// struct Watched {
    ///     since: u64,
    ///     task: Kept<Task>,
    ///     buffer: Kept<Owned<Buffer>>,
    /// }
    /// ```
    Kept<O>[Owner] = 1, "a pointer", {
        let kind = if O::PER_CPU { FieldKind::KeptPerCpu } else { FieldKind::Kept };
        Fields::to(kind, O::TARGET, 0)
    };

    /// A pointer to an object of the kernel that keeps nothing alive. A read
    /// through it can find other data or, once the memory is gone, zeros.
    /// Needs Linux 6.4.
    Untracked<O>[Owner] = 1, "a pointer",
        Fields::to(FieldKind::Untracked, O::TARGET, 0);

    /// Memory of a process that a program can use without a copy. Only the
    /// value of a `TaskStorage` can have it. Needs Linux 6.13.
    ///
    /// The host puts the address into it, see `loader::Storage::share`. `T` is
    /// a struct with `#[derive(Plain)]` that is only data, and the value must
    /// not cross the end of a page.
    UserPage<T>[Plain] = 1, "shared memory", {
        assert!(T::FIELDS.is_empty(), "shared memory has no parts that belong to Linux");
        assert!(size_of::<T>() != 0 && size_of::<T>() <= 1 << 16);
        #[allow(clippy::cast_possible_truncation, reason = "checked above")]
        Fields::to(FieldKind::UserPage, T::NAME, size_of::<T>() as u32)
    };
}

impl<T> UserPage<T> {
    /// Share the value at this address of the calling process. This only
    /// notes the address, see `loader::Storage::share` for the rules.
    #[must_use]
    pub fn at(address: NonNull<T>) -> Self {
        Self([address.as_ptr() as usize as u64], PhantomData)
    }
}
