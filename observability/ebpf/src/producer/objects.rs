//! What a program does with its own objects, and with lists, trees and
//! pointers at their place in a map.
//!
//! The types themselves are in [`crate::objects`].

#[cfg(target_arch = "bpf")]
use core::arch::asm;
use core::ffi::c_void;
use core::ops::{ControlFlow, Deref};
use core::ptr::{NonNull, null_mut};

use super::helpers::status;
use super::maps::{Slot, Split};
use super::{KernelPtr, each, raw};
use crate::Plain;
use crate::fields::FieldKind;
use crate::objects::{Cgroup, Kept, List, Owned, Owner, PerCpu, Task, Tree, Untracked, UserPage};

// The verifier fills in the arguments called `meta` and `offset`. Kernels
// before 7.0 count them. Later ones have functions without them and ignore
// what is in the registers.
unsafe extern "C" {
    fn bpf_obj_new(ty: u64, meta: *mut c_void) -> *mut c_void;
    fn bpf_obj_drop(object: *mut c_void, meta: *mut c_void);
    fn bpf_percpu_obj_new(ty: u64, meta: *mut c_void) -> *mut c_void;
    fn bpf_percpu_obj_drop(object: *mut c_void, meta: *mut c_void);
    fn bpf_refcount_acquire(object: *mut c_void, meta: *mut c_void) -> *mut c_void;

    fn bpf_list_push_front(
        list: *mut c_void,
        node: *mut c_void,
        meta: *mut c_void,
        offset: u64,
    ) -> i32;
    fn bpf_list_push_back(
        list: *mut c_void,
        node: *mut c_void,
        meta: *mut c_void,
        offset: u64,
    ) -> i32;
    fn bpf_list_add(
        list: *mut c_void,
        node: *mut c_void,
        before: *mut c_void,
        meta: *mut c_void,
        offset: u64,
    ) -> i32;
    fn bpf_list_pop_front(list: *mut c_void) -> *mut c_void;
    fn bpf_list_pop_back(list: *mut c_void) -> *mut c_void;
    fn bpf_list_del(list: *mut c_void, node: *mut c_void) -> *mut c_void;
    fn bpf_list_front(list: *mut c_void) -> *mut c_void;
    fn bpf_list_back(list: *mut c_void) -> *mut c_void;
    fn bpf_list_is_first(list: *mut c_void, node: *mut c_void) -> bool;
    fn bpf_list_is_last(list: *mut c_void, node: *mut c_void) -> bool;
    fn bpf_list_empty(list: *mut c_void) -> bool;

    fn bpf_rbtree_add(
        tree: *mut c_void,
        node: *mut c_void,
        less: extern "C" fn(*mut c_void, *mut c_void) -> u64,
        meta: *mut c_void,
        offset: u64,
    ) -> i32;
    fn bpf_rbtree_remove(tree: *mut c_void, node: *mut c_void) -> *mut c_void;
    fn bpf_rbtree_first(tree: *mut c_void) -> *mut c_void;
    fn bpf_rbtree_root(tree: *mut c_void) -> *mut c_void;
    fn bpf_rbtree_left(tree: *mut c_void, node: *mut c_void) -> *mut c_void;
    fn bpf_rbtree_right(tree: *mut c_void, node: *mut c_void) -> *mut c_void;

    fn bpf_task_from_pid(pid: i32) -> *mut u8;
    fn bpf_task_from_vpid(pid: i32) -> *mut u8;
    fn bpf_task_acquire(task: *mut u8) -> *mut u8;
    fn bpf_task_release(task: *mut u8);
    fn bpf_task_under_cgroup(task: *mut u8, cgroup: *mut u8) -> i64;
    fn bpf_task_get_cgroup1(task: *mut u8, hierarchy: i32) -> *mut u8;
    fn bpf_cgroup_from_id(id: u64) -> *mut u8;
    fn bpf_cgroup_acquire(cgroup: *mut u8) -> *mut u8;
    fn bpf_cgroup_ancestor(cgroup: *mut u8, level: i32) -> *mut u8;
    fn bpf_cgroup_release(cgroup: *mut u8);
}

/// An [`Owner`] in a program, which can give its reference away and take it
/// back.
///
/// # Safety
///
/// `from_raw` must rebuild the value that `into_raw` took apart, and `drop`
/// of the value must release exactly one reference to an object of the type
/// [`Owner::TARGET`].
pub unsafe trait Held: Owner {
    /// Access to the object without a reference to it.
    type View: Copy;

    /// Give up the value without a release.
    fn into_raw(self) -> NonNull<c_void>;

    /// Own a reference again.
    ///
    /// # Safety
    ///
    /// The pointer must come with one reference that nothing else releases.
    unsafe fn from_raw(raw: NonNull<c_void>) -> Self;

    /// Look at an object that something else keeps alive.
    ///
    /// # Safety
    ///
    /// The pointer must refer to an object of the right type. The verifier
    /// checks how long it does.
    unsafe fn view(raw: NonNull<c_void>) -> Self::View;
}

macro_rules! held {
    ($($name:ident: $release:ident;)*) => {$(
        // SAFETY: Both directions keep the pointer, and the drop below
        // releases it once.
        unsafe impl Held for $name {
            type View = KernelPtr<u8>;

            #[inline(always)]
            fn into_raw(self) -> NonNull<c_void> {
                let raw = self.0.cast();
                core::mem::forget(self);
                raw
            }

            #[inline(always)]
            unsafe fn from_raw(raw: NonNull<c_void>) -> Self {
                Self(raw.cast())
            }

            #[inline(always)]
            unsafe fn view(raw: NonNull<c_void>) -> KernelPtr<u8> {
                KernelPtr::from_address(raw.as_ptr() as u64)
            }
        }

        impl $name {
            /// The structure of the kernel, to read its members.
            #[inline(always)]
            #[must_use]
            pub fn pointer(&self) -> KernelPtr<u8> {
                KernelPtr::from_address(self.0.as_ptr() as u64)
            }
        }

        impl Drop for $name {
            #[inline(always)]
            fn drop(&mut self) {
                // SAFETY: The value owns one reference.
                unsafe { $release(self.0.as_ptr()) }
            }
        }
    )*};
}

held! {
    Task: bpf_task_release;
    Cgroup: bpf_cgroup_release;
}

impl Task {
    /// Find a task by its ID in the initial namespace.
    #[inline(always)]
    #[must_use]
    pub fn from_pid(pid: i32) -> Option<Self> {
        // SAFETY: The function takes any number.
        NonNull::new(unsafe { bpf_task_from_pid(pid) }).map(Self)
    }

    /// Find a task by its ID in the namespace of the current thread. Needs
    /// Linux 6.13.
    #[inline(always)]
    #[must_use]
    pub fn from_vpid(pid: i32) -> Option<Self> {
        // SAFETY: The function takes any number.
        NonNull::new(unsafe { bpf_task_from_vpid(pid) }).map(Self)
    }

    /// Hold a task that the verifier knows, such as a parameter of `tp_btf`
    /// or the result of [`Slot::load`](Slot#method.load) in an
    /// [`rcu`](super::rcu) section. `None` if it is already being freed.
    #[inline(always)]
    #[must_use]
    pub fn hold<T>(task: KernelPtr<T>) -> Option<Self> {
        // SAFETY: The verifier refuses anything but a task that it knows.
        NonNull::new(unsafe { bpf_task_acquire(task.address() as *mut u8) }).map(Self)
    }

    /// Whether the task is in this cgroup or in one below it. Needs Linux 6.5.
    #[inline(always)]
    #[must_use]
    pub fn is_under(&self, cgroup: &Cgroup) -> bool {
        // SAFETY: Both values hold a reference.
        unsafe { bpf_task_under_cgroup(self.0.as_ptr(), cgroup.0.as_ptr()) == 1 }
    }

    /// The cgroup of the task in a hierarchy of version 1. Needs Linux 6.8.
    #[inline(always)]
    #[must_use]
    pub fn cgroup1(&self, hierarchy: i32) -> Option<Cgroup> {
        // SAFETY: The value holds a reference.
        NonNull::new(unsafe { bpf_task_get_cgroup1(self.0.as_ptr(), hierarchy) }).map(Cgroup)
    }
}

impl Cgroup {
    /// Find a cgroup by the number that [`cgroup_id`](super::cgroup_id)
    /// returns.
    #[inline(always)]
    #[must_use]
    pub fn from_id(id: u64) -> Option<Self> {
        // SAFETY: The function takes any number.
        NonNull::new(unsafe { bpf_cgroup_from_id(id) }).map(Self)
    }

    /// Hold a cgroup that the verifier knows, such as a parameter of `tp_btf`.
    /// `None` if it is already being freed.
    #[inline(always)]
    #[must_use]
    pub fn hold<T>(cgroup: KernelPtr<T>) -> Option<Self> {
        // SAFETY: The verifier refuses anything but a cgroup that it knows.
        NonNull::new(unsafe { bpf_cgroup_acquire(cgroup.address() as *mut u8) }).map(Self)
    }

    /// The cgroup above this one with this distance from the root, where the
    /// root has zero.
    #[inline(always)]
    #[must_use]
    pub fn ancestor(&self, level: i32) -> Option<Self> {
        // SAFETY: The value holds a reference.
        NonNull::new(unsafe { bpf_cgroup_ancestor(self.0.as_ptr(), level) }).map(Self)
    }
}

/// Refuse a type that Linux does not allocate for a program.
const fn object<T: Plain>() {
    let fields = T::FIELDS.as_slice();
    let (mut list, mut tree) = (false, false);
    let mut i = 0;
    while i < fields.len() {
        let kind = fields[i].kind;
        assert!(
            kind.fits_objects(),
            "an object cannot have a timer, work or shared memory"
        );
        list |= matches!(kind, FieldKind::ListNode);
        tree |= matches!(kind, FieldKind::TreeNode);
        i += 1;
    }
    assert!(
        !(list && tree) || T::FIELDS.has(FieldKind::RefCount),
        "an object for a list and a tree needs a `RefCount`"
    );
    assert!(
        T::FIELDS.locked(),
        "a list or a tree needs a `SpinLock` in the same struct"
    );
    assert!(size_of::<T>() != 0, "an object has at least one byte");
}

/// Offset of the node that a list or tree uses.
const fn node<T: Plain>(kind: FieldKind, chosen: usize) -> usize {
    match T::FIELDS.node(kind, chosen) {
        Some(offset) => offset as usize,
        None => {
            panic!("name one node of this kind, as in `List<Job, {{ offset_of!(Job, node) }}>`")
        }
    }
}

/// Keep the compiler from calculating with a pointer before the check for
/// null, which the verifier refuses.
#[inline(always)]
fn settled(pointer: NonNull<c_void>) -> NonNull<c_void> {
    // SAFETY: The empty instruction keeps the pointer.
    #[cfg(target_arch = "bpf")]
    unsafe {
        let mut raw = pointer.as_ptr();
        asm!("/* {0} */", inout(reg) raw, options(nostack, preserves_flags));
        NonNull::new_unchecked(raw)
    }
    #[cfg(not(target_arch = "bpf"))]
    pointer
}

/// The object around a node.
///
/// # Safety
///
/// A pointer that is not null must refer to a node at this offset in a T.
#[inline(always)]
unsafe fn around<T>(node: *mut c_void, offset: usize) -> Option<NonNull<T>> {
    let node = settled(NonNull::new(node)?);

    // SAFETY: The caller promises that the object starts there.
    Some(unsafe { node.byte_sub(offset) }.cast())
}

impl<T: Split> Owned<T> {
    /// Allocate an object with this value. Parts that belong to Linux are set
    /// up as empty. `None` if there is no memory.
    ///
    /// ```ignore
    /// let job = Owned::new(&Job { cost: 5, ..Job::default() })?;
    /// let backlog = BACKLOG.slot(0)?.parts();
    /// backlog.lock.with(|| backlog.jobs.push_back(job));
    /// ```
    ///
    /// A program cannot allocate or free while it holds a lock. So return an
    /// object that you take out of a list from the closure of the lock, and
    /// let it go after that.
    #[inline(always)]
    #[must_use]
    pub fn new(value: &T) -> Option<Self> {
        const { object::<T>() };

        // SAFETY: The loader has replaced the ID by that of a type with the
        // size of T.
        let new = NonNull::new(unsafe { bpf_obj_new(T::id(), null_mut()) })?.cast();

        // SAFETY: The memory is new and has the size and alignment of a T.
        unsafe { T::fill(new.as_ptr(), value) };
        Some(Self(new))
    }
}

impl<T: Plain> Deref for Owned<T> {
    type Target = Slot<T>;

    #[inline(always)]
    fn deref(&self) -> &Slot<T> {
        Slot::shared(&self.0)
    }
}

impl<T> Drop for Owned<T> {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: The value owns one reference.
        unsafe { bpf_obj_drop(self.0.as_ptr().cast(), null_mut()) }
    }
}

// SAFETY: Both directions keep the pointer, and the drop above releases it
// once.
unsafe impl<T: Split> Held for Owned<T> {
    type View = Slot<T>;

    #[inline(always)]
    fn into_raw(self) -> NonNull<c_void> {
        let raw = self.0.cast();
        core::mem::forget(self);
        raw
    }

    #[inline(always)]
    unsafe fn from_raw(raw: NonNull<c_void>) -> Self {
        let _ = T::id();
        Self(raw.cast())
    }

    #[inline(always)]
    unsafe fn view(raw: NonNull<c_void>) -> Slot<T> {
        let _ = T::id();

        // SAFETY: The caller promises a T.
        unsafe { Slot::known(raw.as_ptr()) }
    }
}

impl<T: Split> Slot<T> {
    /// Become one more owner of an [`Owned`] object with a
    /// [`RefCount`](crate::RefCount). `None` if its last owner is already gone.
    ///
    /// The object is an [`Owned`] one, one that a list or a tree shows under
    /// its lock, or the result of [`Slot::load`](Slot#method.load) in an
    /// [`rcu`](super::rcu) section. The verifier refuses all others.
    #[inline(always)]
    #[must_use]
    pub fn share(self) -> Option<Owned<T>> {
        const {
            assert!(
                T::FIELDS.has(FieldKind::RefCount),
                "an object with several owners needs a `RefCount`"
            );
        }
        let _ = T::id();

        // SAFETY: The verifier accepts only an object with a count.
        NonNull::new(unsafe { bpf_refcount_acquire(self.as_ptr().cast(), null_mut()) })
            .map(|new| Owned(new.cast()))
    }
}

/// The copies of a [`PerCpu`] object, from [`Slot::load`](Slot#method.load) of
/// its [`Kept`] pointer.
pub struct Copies<T>(NonNull<T>);

impl<T> Clone for Copies<T> {
    #[inline(always)]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Copies<T> {}

impl<T: Plain> Copies<T> {
    /// The copy of this CPU.
    #[inline(always)]
    #[must_use]
    pub fn here(self) -> Slot<T> {
        // SAFETY: The verifier accepts only an object for each CPU, and the
        // helper returns the place of a T.
        unsafe { Slot::known(raw::this_cpu_ptr(self.0.as_ptr().cast()).cast()) }
    }

    /// The copy of a CPU, `None` for one that cannot exist.
    #[inline(always)]
    #[must_use]
    pub fn on(self, cpu: u32) -> Option<Slot<T>> {
        // SAFETY: As above, and the helper checks the number.
        unsafe { Slot::new(raw::per_cpu_ptr(self.0.as_ptr().cast(), cpu).cast()) }
    }

    /// Give every copy this value, one after the other.
    ///
    /// # Errors
    ///
    /// Returns the negative Linux error of the loop, which does not happen on
    /// any supported number of CPUs.
    #[inline(always)]
    pub fn fill(self, value: &T) -> Result<(), i64> {
        each(0..MAX_CPUS, |cpu| {
            let Some(copy) = self.on(cpu.cast_unsigned()) else {
                return ControlFlow::Break(());
            };

            // SAFETY: Every bit pattern is a valid T, and the place has its
            // size. Other CPUs can see a part of the value.
            unsafe { copy.write(*value) };
            ControlFlow::Continue(())
        })
        .map(|_| ())
    }
}

impl<T: Split> PerCpu<T> {
    /// Allocate an object on each CPU. `None` if there is no memory.
    ///
    /// Linux lets a program use the copies only through a [`Kept`] pointer in
    /// a map. They can contain what an earlier object left there, so give all
    /// of them a value first:
    ///
    /// ```ignore
    /// let watched = WATCHED.slot(&key)?.parts();
    /// let old = watched.hits.replace(PerCpu::new()?);
    /// rcu(|| watched.hits.load()?.fill(&Hits::default()).ok())?;
    ///
    /// // Later, also in other programs:
    /// rcu(|| Some(watched.hits.load()?.here().parts().count.add(1)));
    /// ```
    #[inline(always)]
    #[must_use]
    pub fn new() -> Option<Self> {
        const {
            assert!(
                T::FIELDS.is_empty(),
                "an object for each CPU has no parts that belong to Linux"
            );
            assert!(
                size_of::<T>() != 0 && size_of::<T>() <= 512,
                "an object for each CPU has up to 512 bytes"
            );
        }

        // SAFETY: The loader has replaced the ID by that of a type with the
        // size of T.
        let new = unsafe { bpf_percpu_obj_new(T::id(), null_mut()) };
        NonNull::new(new).map(|new| Self(new.cast()))
    }
}

/// More than any kernel supports.
const MAX_CPUS: i32 = 1 << 16;

impl<T> Drop for PerCpu<T> {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: The value owns the object.
        unsafe { bpf_percpu_obj_drop(self.0.as_ptr().cast(), null_mut()) }
    }
}

// SAFETY: Both directions keep the pointer, and the drop above releases it
// once.
unsafe impl<T: Split> Held for PerCpu<T> {
    type View = Copies<T>;

    #[inline(always)]
    fn into_raw(self) -> NonNull<c_void> {
        let raw = self.0.cast();
        core::mem::forget(self);
        raw
    }

    #[inline(always)]
    unsafe fn from_raw(raw: NonNull<c_void>) -> Self {
        let _ = T::id();
        Self(raw.cast())
    }

    #[inline(always)]
    unsafe fn view(raw: NonNull<c_void>) -> Copies<T> {
        let _ = T::id();
        Copies(raw.cast())
    }
}

impl<O: Held> Slot<Kept<O>> {
    /// Put an object in and take out the one that was there, in one step.
    ///
    /// ```ignore
    /// let watched = WATCHED.slot(&key)?.parts();
    /// let before: Option<Task> = watched.task.replace(Task::from_pid(1)?);
    /// ```
    #[inline(always)]
    #[must_use = "this is the object that was there, and dropping it releases it"]
    pub fn replace(self, new: O) -> Option<O> {
        self.exchange(new.into_raw().as_ptr())
    }

    /// Take the object out and leave null.
    #[inline(always)]
    #[must_use = "dropping the object releases it"]
    pub fn take(self) -> Option<O> {
        self.exchange(null_mut())
    }

    #[inline(always)]
    fn exchange(self, new: *mut c_void) -> Option<O> {
        // SAFETY: The verifier accepts only a pointer in a map or object, and
        // an owned object of its type or null. The result comes with the
        // reference that the pointer had.
        let old = unsafe { raw::kptr_xchg(self.as_ptr().cast(), new) };
        NonNull::new(old.cast()).map(|old| unsafe { O::from_raw(old) })
    }

    /// Look at the object without taking it out. Call this in an
    /// [`rcu`](super::rcu) section, even in a program that cannot sleep.
    ///
    /// ```ignore
    /// let pid = rcu(|| {
    ///     let task = watched.task.load()?;
    ///     Some(task.load(field!(task_struct.pid: i32)))
    /// });
    /// ```
    ///
    /// Another CPU can release the object at the same time. Linux keeps its
    /// memory until the end of the section, where the verifier refuses any
    /// further use.
    #[inline(always)]
    #[must_use]
    pub fn load(self) -> Option<O::View> {
        // SAFETY: The load is one aligned access to a pointer, which is null
        // or refers to an object of this type.
        unsafe {
            let raw = self.as_ptr().cast::<*mut c_void>().read_volatile();
            NonNull::new(raw).map(|raw| O::view(raw))
        }
    }
}

impl<O: Owner> Slot<Untracked<O>> {
    /// Note where an object is.
    #[inline(always)]
    pub fn set(self, object: KernelPtr<u8>) {
        // SAFETY: The store is one aligned access. The verifier accepts only
        // a pointer to an object of this type.
        unsafe {
            let object = object.address() as *mut c_void;
            self.as_ptr().cast::<*mut c_void>().write_volatile(object);
        }
    }

    /// Forget the object.
    #[inline(always)]
    pub fn clear(self) {
        // SAFETY: The store is one aligned access.
        unsafe { self.as_ptr().cast::<u64>().write_volatile(0) }
    }

    /// The address that was noted, `None` for null. The object can be gone.
    #[inline(always)]
    #[must_use]
    pub fn load(self) -> Option<KernelPtr<u8>> {
        // SAFETY: The load is one aligned access to a pointer.
        let raw = unsafe { self.as_ptr().cast::<*mut u8>().read_volatile() };
        NonNull::new(raw).map(|raw| KernelPtr::from_address(raw.as_ptr() as u64))
    }
}

impl<T: Plain> Slot<UserPage<T>> {
    /// The memory that the host shares, `None` if it does not.
    #[inline(always)]
    #[must_use]
    pub fn load(self) -> Option<Slot<T>> {
        // SAFETY: The load is one aligned access to a pointer. Linux has
        // checked that a T fits there, and keeps the page.
        unsafe { Slot::new(self.as_ptr().cast::<*mut c_void>().read_volatile()) }
    }
}

macro_rules! inserts {
    ($($(#[$doc:meta])* $name:ident = $function:ident;)*) => {$(
        $(#[$doc])*
        ///
        /// # Errors
        ///
        /// Returns the function's negative Linux error, `EINVAL` if the object
        /// is already in a list through this node. Linux then releases the
        /// reference.
        #[inline(always)]
        pub fn $name(self, object: Owned<T>) -> Result<(), i64> {
            let node = Self::node(&object);
            let _ = Held::into_raw(object);

            // SAFETY: The verifier accepts only a list whose lock is held and
            // an owned object of its type.
            status(unsafe { $function(self.as_ptr().cast(), node, null_mut(), 0) }.into())
        }
    )*};
}

macro_rules! removes {
    ($root:literal: $($(#[$doc:meta])* $name:ident($($node:ident)?) = $function:ident;)*) => {$(
        $(#[$doc])*
        #[doc = concat!("`None` if ", $root, ".")]
        #[inline(always)]
        #[must_use = "dropping the object releases it, which is refused under a lock"]
        pub fn $name(self $(, $node: Slot<T>)?) -> Option<Owned<T>> {
            let _ = T::id();

            // SAFETY: The verifier accepts only a root whose lock is held.
            // The result is a node of a T, with one reference.
            unsafe {
                let node = $function(self.as_ptr().cast() $(, Self::node(&$node))?);
                around(node, Self::NODE).map(Owned)
            }
        }
    )*};
}

macro_rules! shows {
    ($root:literal: $($(#[$doc:meta])* $name:ident($($node:ident)?) = $function:ident;)*) => {$(
        $(#[$doc])*
        #[doc = concat!("`None` if ", $root, ".")]
        ///
        /// The verifier refuses to use the result after the lock is released.
        #[inline(always)]
        #[must_use]
        pub fn $name(self $(, $node: Slot<T>)?) -> Option<Slot<T>> {
            let _ = T::id();

            // SAFETY: The verifier accepts only a root whose lock is held.
            // The result is a node of a T.
            unsafe {
                let node = $function(self.as_ptr().cast() $(, Self::node(&$node))?);
                around::<T>(node, Self::NODE).map(|object| Slot::known(object.as_ptr().cast()))
            }
        }
    )*};
}

/// Use it in the closure of the lock next to it.
///
/// ```ignore
/// let backlog = BACKLOG.slot(0)?.parts();
/// let job = Owned::new(&Job { cost: 5, ..Job::default() })?;
/// backlog.lock.with(|| backlog.jobs.push_back(job));
///
/// // The job leaves the closure before it is dropped.
/// let next = backlog.lock.with(|| backlog.jobs.pop_front());
/// ```
impl<T: Split, const NODE: usize> Slot<List<T, NODE>> {
    /// Offset of the node in an object.
    const NODE: usize = node::<T>(FieldKind::ListNode, NODE);

    #[inline(always)]
    fn node(object: &Slot<T>) -> *mut c_void {
        // SAFETY: The offset is inside of a T.
        unsafe { object.as_ptr().byte_add(Self::NODE).cast() }
    }

    inserts! {
        /// Add an object at the front.
        push_front = bpf_list_push_front;

        /// Add an object at the end.
        push_back = bpf_list_push_back;
    }

    /// Add an object behind one that is in the list. Needs Linux 7.2.
    ///
    /// # Errors
    ///
    /// As [`Self::push_back`], and `EINVAL` if `before` is not in this list.
    #[inline(always)]
    pub fn insert_after(self, before: Slot<T>, object: Owned<T>) -> Result<(), i64> {
        let node = Self::node(&object);
        let _ = Held::into_raw(object);
        let (list, before) = (self.as_ptr().cast(), Self::node(&before));

        // SAFETY: The verifier accepts only a list whose lock is held, an
        // owned object of its type, and one that such a list has shown.
        status(unsafe { bpf_list_add(list, node, before, null_mut(), 0) }.into())
    }

    removes! {
        "the list is empty":

        /// Take the first object out.
        pop_front() = bpf_list_pop_front;

        /// Take the last object out.
        pop_back() = bpf_list_pop_back;
    }

    removes! {
        "it is not in this list":

        /// Take an object out that the list has shown. Needs Linux 7.2.
        remove(object) = bpf_list_del;
    }

    shows! {
        "the list is empty":

        /// The first object, which stays in the list. Needs Linux 6.16.
        front() = bpf_list_front;

        /// The last object, which stays in the list. Needs Linux 6.16.
        back() = bpf_list_back;
    }

    /// Whether the list has no objects. Needs Linux 7.2.
    #[inline(always)]
    #[must_use]
    pub fn is_empty(self) -> bool {
        let _ = T::id();

        // SAFETY: The verifier accepts only a list whose lock is held.
        unsafe { bpf_list_empty(self.as_ptr().cast()) }
    }

    /// Whether this object is the first. Needs Linux 7.2.
    #[inline(always)]
    #[must_use]
    pub fn is_first(self, object: Slot<T>) -> bool {
        // SAFETY: As above, and only an object that a list has shown.
        unsafe { bpf_list_is_first(self.as_ptr().cast(), Self::node(&object)) }
    }

    /// Whether this object is the last. Needs Linux 7.2.
    #[inline(always)]
    #[must_use]
    pub fn is_last(self, object: Slot<T>) -> bool {
        // SAFETY: As above.
        unsafe { bpf_list_is_last(self.as_ptr().cast(), Self::node(&object)) }
    }
}

/// Use it in the closure of the lock next to it.
impl<T: Split, const NODE: usize> Slot<Tree<T, NODE>> {
    /// Offset of the node in an object.
    const NODE: usize = node::<T>(FieldKind::TreeNode, NODE);

    #[inline(always)]
    fn node(object: &Slot<T>) -> *mut c_void {
        // SAFETY: The offset is inside of a T.
        unsafe { object.as_ptr().byte_add(Self::NODE).cast() }
    }

    /// Add an object. `less` tells whether its first argument belongs in front
    /// of the second, and cannot use variables from around it.
    ///
    /// ```ignore
    /// queue.lock.with(|| {
    ///     queue.by_cost.add(job, |a, b| a.parts().cost.get() < b.parts().cost.get())
    /// })?;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the function's negative Linux error, `EINVAL` if the object is
    /// already in a tree through this node. Linux then releases the
    /// reference.
    #[inline(always)]
    pub fn add<F>(self, object: Owned<T>, less: F) -> Result<(), i64>
    where
        F: Fn(Slot<T>, Slot<T>) -> bool + Copy + 'static,
    {
        const {
            assert!(
                size_of::<F>() == 0,
                "the kernel calls the closure, so it cannot use variables from around it"
            );
        }
        let _ = less;
        let node = Self::node(&object);
        let _ = Held::into_raw(object);
        let less = compare::<T, NODE, F>;

        // SAFETY: The verifier accepts only a tree whose lock is held and an
        // owned object of its type.
        status(unsafe { bpf_rbtree_add(self.as_ptr().cast(), node, less, null_mut(), 0) }.into())
    }

    removes! {
        "it is not in this tree":

        /// Take an object out that the tree has shown.
        remove(object) = bpf_rbtree_remove;
    }

    /// Take the first object out. `None` if the tree is empty.
    #[inline(always)]
    #[must_use = "dropping the object releases it, which is refused under a lock"]
    pub fn pop_first(self) -> Option<Owned<T>> {
        self.remove(self.first()?)
    }

    shows! {
        "the tree is empty":

        /// The first object in the order of the tree.
        first() = bpf_rbtree_first;

        /// The object at the top, from which [`Self::left`] and
        /// [`Self::right`] lead down to all others. Needs Linux 6.16.
        root() = bpf_rbtree_root;
    }

    shows! {
        "there is none":

        /// The object below this one on the side of those in front of it.
        /// Needs Linux 6.16.
        left(object) = bpf_rbtree_left;

        /// The object below this one on the side of those behind it. Needs
        /// Linux 6.16.
        right(object) = bpf_rbtree_right;
    }
}

/// Run a closure of [`Slot::add`](Slot#method.add) once, with two nodes.
extern "C" fn compare<T, const NODE: usize, F>(a: *mut c_void, b: *mut c_void) -> u64
where
    T: Split,
    F: Fn(Slot<T>, Slot<T>) -> bool + Copy + 'static,
{
    let offset = const { node::<T>(FieldKind::TreeNode, NODE) };

    // SAFETY: Only `add` names this function, for a closure that exists and
    // has no size, and which holds no borrow that could have ended. The kernel
    // passes the nodes of two objects of the tree, never null.
    unsafe {
        let less = NonNull::<F>::dangling().as_ref();
        let (a, b) = (a.byte_sub(offset), b.byte_sub(offset));
        less(Slot::known(a), Slot::known(b)).into()
    }
}
