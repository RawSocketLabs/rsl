//! Values attached to sockets, files, threads and cgroups.

use core::ffi::c_void;
use core::ptr::null_mut;

use super::access::{Slot, input, map};
use super::{
    AttachedStorage, CgroupStorage, InodeStorage, PerCpuAttachedStorage, SocketStorage, TaskStorage,
};
use crate::Plain;
use crate::producer::context::Sock;
use crate::producer::helpers::status;
use crate::producer::{KernelPtr, raw};

/// Create a missing value (`BPF_LOCAL_STORAGE_GET_F_CREATE`).
const CREATE: u64 = 1;

mod sealed {
    pub trait Sealed {
        /// Address of the kernel object.
        fn handle(self) -> *mut core::ffi::c_void;
    }
}

/// A socket that can own a value: a [`Sock`] of a packet or socket program,
/// or the argument of an event.
pub trait SocketOwner: sealed::Sealed {}

impl sealed::Sealed for &Sock<'_> {
    #[inline(always)]
    fn handle(self) -> *mut c_void {
        Sock::handle(self)
    }
}

impl SocketOwner for &Sock<'_> {}

impl<T> sealed::Sealed for KernelPtr<T> {
    #[inline(always)]
    fn handle(self) -> *mut c_void {
        self.address() as *mut c_void
    }
}

impl<T> SocketOwner for KernelPtr<T> {}

macro_rules! storages {
    ($($name:ident, $owner:ident: $ty:ty, $get:ident, $delete:ident;)*) => {$(
        impl<T: Plain> $name<T> {
            /// The owner's value, if a program or the host created one.
            #[inline(always)]
            #[must_use]
            pub fn slot(&'static self, $owner: $ty) -> Option<Slot<T>> {
                // SAFETY: The verifier accepts only a live object of the
                // right type, and tracks the nullable result.
                unsafe { Self::find(map(self), sealed::Sealed::handle($owner), null_mut(), 0) }
            }

            /// The owner's value, created from `initial` if there is none.
            /// `None` if Linux has no memory for it.
            #[inline(always)]
            #[must_use]
            pub fn slot_or(&'static self, $owner: $ty, initial: &T) -> Option<Slot<T>> {
                // SAFETY: As above, and the helper reads one value.
                unsafe {
                    Self::find(map(self), sealed::Sealed::handle($owner), input(initial), CREATE)
                }
            }

            /// Remove the owner's value.
            ///
            /// # Errors
            ///
            /// Returns the helper's negative Linux error, for example without
            /// a value.
            #[inline(always)]
            pub fn delete(&'static self, $owner: $ty) -> Result<(), i64> {
                // SAFETY: As above.
                #[allow(clippy::useless_conversion, reason = "one helper returns an i32")]
                status(unsafe { raw::$delete(map(self), sealed::Sealed::handle($owner)) }.into())
            }

            /// # Safety
            ///
            /// The owner must be null or a kernel object of the right type.
            #[inline(always)]
            unsafe fn find(
                map: *mut c_void,
                owner: *mut c_void,
                initial: *mut c_void,
                flags: u64,
            ) -> Option<Slot<T>> {
                if owner.is_null() {
                    return None;
                }

                // SAFETY: The value has type T by the declaration.
                unsafe { Slot::new(raw::$get(map, owner, initial, flags)) }
            }
        }
    )*};
}

storages! {
    SocketStorage, socket: impl SocketOwner, sk_storage_get, sk_storage_delete;
    InodeStorage, inode: KernelPtr<impl Sized>, inode_storage_get, inode_storage_delete;
    TaskStorage, task: KernelPtr<impl Sized>, task_storage_get, task_storage_delete;
    CgroupStorage, cgroup: KernelPtr<impl Sized>, cgrp_storage_get, cgrp_storage_delete;
}

impl<T: Plain> TaskStorage<T> {
    /// The value of the current thread, if there is one.
    #[inline(always)]
    #[must_use]
    pub fn current(&'static self) -> Option<Slot<T>> {
        self.slot(this_task())
    }

    /// The value of the current thread, created from `initial` if there is
    /// none. `None` if Linux has no memory for it.
    #[inline(always)]
    #[must_use]
    pub fn current_or(&'static self, initial: &T) -> Option<Slot<T>> {
        self.slot_or(this_task(), initial)
    }

    /// Remove the value of the current thread.
    ///
    /// # Errors
    ///
    /// Returns the helper's negative Linux error, for example without a
    /// value.
    #[inline(always)]
    pub fn delete_current(&'static self) -> Result<(), i64> {
        self.delete(this_task())
    }
}

/// The current thread, with a type that the verifier knows.
#[inline(always)]
fn this_task() -> KernelPtr<c_void> {
    // SAFETY: The helper has no arguments.
    KernelPtr::from_address(unsafe { raw::get_current_task_btf() } as u64)
}

macro_rules! attached {
    ($($name:ident)*) => {$(
        impl<T: Plain> $name<T> {
            /// The value for the cgroup whose attachment runs the program.
            #[inline(always)]
            #[must_use]
            pub fn slot(&'static self) -> Slot<T> {
                // SAFETY: The helper never returns null, and the value has
                // type T by the declaration.
                unsafe { Slot::known(raw::get_local_storage(map(self), 0)) }
            }
        }
    )*};
}

attached!(AttachedStorage PerCpuAttachedStorage);
