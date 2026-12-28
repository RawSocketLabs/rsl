//! Memory that programs share with each other and with the host.

use core::arch::asm;
use core::ffi::c_void;

use super::Arena;
use super::access::{Slot, map};
use crate::arena::ROOT;
use crate::producer::helpers::status;
use crate::{ArenaPtr, Plain};

unsafe extern "C" {
    fn bpf_arena_alloc_pages(
        map: *mut c_void,
        address: u64,
        pages: u32,
        node: i32,
        flags: u64,
    ) -> *mut c_void;
    fn bpf_arena_free_pages(map: *mut c_void, address: u64, pages: u32);
    fn bpf_arena_reserve_pages(map: *mut c_void, address: u64, pages: u32) -> i32;
}

/// The address through which a program reaches a place in an arena. Linux
/// keeps only the low 32 bits of the number, and adds them to the start of
/// this program's only arena.
#[cfg_attr(not(target_arch = "bpf"), allow(unused_variables, unused_mut))]
#[inline(always)]
fn reach(arena: *mut c_void, mut address: u64) -> *mut c_void {
    // The verifier learns from the map which arena the program uses. It
    // refuses the instruction in a program without one.
    //
    // SAFETY: The instruction changes only this register, and does not use
    // memory.
    #[cfg(target_arch = "bpf")]
    unsafe {
        asm!(
            "{address} = addr_space_cast({address}, 0, 1)",
            "/* {arena} */",
            address = inout(reg) address,
            arena = in(reg) arena,
            options(nostack, nomem, preserves_flags),
        );
    }
    address as *mut c_void
}

/// The number that every program and every process uses for a place in the
/// arena, zero for a null pointer.
#[cfg_attr(not(target_arch = "bpf"), allow(unused_variables, unused_mut))]
#[inline(always)]
fn name(arena: *mut c_void, place: *mut c_void) -> u64 {
    let mut address = place as u64;

    // SAFETY: As for `reach`.
    #[cfg(target_arch = "bpf")]
    unsafe {
        asm!(
            "{address} = addr_space_cast({address}, 1, 0)",
            "/* {arena} */",
            address = inout(reg) address,
            arena = in(reg) arena,
            options(nostack, nomem, preserves_flags),
        );
    }
    address
}

impl<T: Plain> Arena<T> {
    /// The place of the value at the start of the arena. The loader gives it
    /// memory before any program runs, and it starts out as zeros.
    #[inline(always)]
    #[must_use]
    pub fn root(&'static self) -> Slot<T> {
        // SAFETY: The arena starts with a T, which `new` checks. The address
        // is not zero.
        unsafe { Slot::known(reach(map(self), ROOT.into())) }
    }

    /// The pointer to [`Self::root`].
    #[inline(always)]
    #[must_use]
    pub fn root_ptr(&'static self) -> ArenaPtr<T> {
        ArenaPtr::from_address(name(map(self), ROOT as usize as *mut c_void))
    }

    /// The place behind a pointer. `None` if the pointer is null or not
    /// aligned for a `V`.
    ///
    /// Nothing else can go wrong: where the arena has no memory, a read gives
    /// zeros and a write is lost. There [`Slot::compare_exchange`] can report
    /// success and the other functions with a result can return any number,
    /// although nothing was stored. Any program and the host can change the
    /// place at the same time, so use [`Slot::get`] and its neighbors on
    /// integers and pointers. On x86-64 those that change a value in one step
    /// need Linux 6.10 in an arena.
    ///
    /// ```ignore
    /// let node = HEAP.slot(HEAP.root().parts().first.get())?.parts();
    /// total += node.value.get();
    /// ```
    #[inline(always)]
    #[must_use]
    pub fn slot<V: Plain>(&'static self, pointer: ArenaPtr<V>) -> Option<Slot<V>> {
        const {
            assert!(
                V::FIELDS.is_empty(),
                "Linux has no timers, locks, lists or pointers of its own in an arena"
            );
        }

        // Linux looks only at this half.
        let low = pointer.address() & u64::from(u32::MAX);
        if low == 0 || low % align_of::<V>() as u64 != 0 {
            return None;
        }

        // SAFETY: The pointer is not null and aligned. Linux adds it to the
        // start of the arena, so every place within 4 GiB belongs to the
        // arena or is a hole, which the kernel handles. Any bytes are a V.
        Some(unsafe { Slot::known(reach(map(self), pointer.address())) })
    }

    /// Get memory for a number of pages next to each other, filled with
    /// zeros. `None` if the arena or the machine has no room.
    ///
    /// A page is what the processor uses, 4096 bytes on x86-64. Divide it
    /// with [`ArenaPtr::add`]. Before Linux 7.0 only a `sleepable` program
    /// can do this.
    #[inline(always)]
    #[must_use]
    pub fn allocate_pages<V: Plain>(&'static self, count: u32) -> Option<ArenaPtr<V>> {
        // SAFETY: The map is an arena. Linux chooses the place, on any NUMA
        // node.
        let place = unsafe { bpf_arena_alloc_pages(map(self), 0, count, -1, 0) };
        let pointer = ArenaPtr::from_address(name(map(self), place));
        if pointer.is_null() {
            None
        } else {
            Some(pointer)
        }
    }

    /// Give back a number of pages, from the one that the pointer is in.
    ///
    /// Everything on these pages is gone, also what others still use. Later
    /// reads there give zeros or what the next owner writes. Keep the page of
    /// the root. Before Linux 7.0 only a `sleepable` program can do this.
    #[inline(always)]
    pub fn free_pages<V>(&'static self, pointer: ArenaPtr<V>, count: u32) {
        // SAFETY: The map is an arena. Linux checks the range, and handles
        // access to a page without memory.
        unsafe { bpf_arena_free_pages(map(self), pointer.address(), count) }
    }

    /// Keep [`Self::allocate_pages`] away from a number of pages that have no
    /// memory yet, for example to guard the end of a buffer. The pointer must
    /// be at the start of a page. Needs Linux 6.17.
    ///
    /// # Errors
    ///
    /// Returns a negative Linux error if a page is in use or outside of the
    /// arena, or if the pointer is not a multiple of 4096. Where pages are
    /// larger, Linux ignores any other pointer that is not at the start of one,
    /// and reports success.
    #[inline(always)]
    pub fn reserve_pages<V>(&'static self, pointer: ArenaPtr<V>, count: u32) -> Result<(), i64> {
        // Linux reports success here and does nothing. No page is smaller.
        if pointer.address() % 4096 != 0 {
            return Err(-22);
        }

        // SAFETY: As for `free_pages`.
        status(unsafe { bpf_arena_reserve_pages(map(self), pointer.address(), count) }.into())
    }
}
