//! Build lists in memory that the host shares, follow those of the host, and
//! try pointers that lead nowhere.

#![no_std]
#![no_main]

use core::mem::offset_of;
use core::ops::ControlFlow;

use rsl_ebpf::producer::{Arena, Array, Global, each, global, map, syscall};
use rsl_ebpf::{ArenaPtr, Plain};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};

rsl_ebpf::object!(license: "GPL");

/// Bytes in a page of this machine.
#[global]
static PAGE: Global<u64> = Global::new(0);

/// Not zero if Linux can change a value in an arena in one step on this processor.
#[global]
static ATOMICS: Global<u32> = Global::new(1);

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Root {
    first: ArenaPtr<Node>,
    count: u64,
    small: u32,
    signed: i32,
}

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Node {
    next: ArenaPtr<Node>,
    value: u64,
}

#[map]
static HEAP: Arena<Root> = Arena::new(64);

/// The first page is for the root, so three are free.
#[map]
static SMALL: Arena<u64> = Arena::new(4);

/// Pointers that another map carries.
#[map]
static KEPT: Array<ArenaPtr<Node>> = Array::new(2);

#[syscall]
fn build() {
    done(0, built());
}

/// Put ten nodes in front of the list.
#[inline(always)]
fn built() -> Checked {
    let root = HEAP.root().parts();
    let page: ArenaPtr<Node> = some!(HEAP.allocate_pages(1));
    check!(page.address().is_multiple_of(PAGE.get()));
    check!(page.address() >> 32 == HEAP.root_ptr().address() >> 32);

    let mut failed = 0;
    good!(each(0..10, |index| {
        let index = u64::from(index.cast_unsigned());
        let node = page.add(index);
        let Some(place) = HEAP.slot(node) else {
            failed = u64::from(line!());
            return ControlFlow::Break(());
        };
        let place = place.parts();
        place.value.set(index + 1);
        let before = root.first.get();
        place.next.set(before);
        if ATOMICS.get() == 0 {
            root.first.set(node);
            root.count.set(root.count.get() + 1);
        } else if root.first.compare_exchange(before, node).is_ok() {
            root.count.add(1);
        } else {
            failed = u64::from(line!());
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }));
    check!(failed == 0);
    some!(KEPT.slot(0)).set(page);
    Ok(())
}

#[syscall]
fn walk() {
    done(1, walked());
}

/// Follow a list that the host has made.
#[inline(always)]
fn walked() -> Checked {
    let root = HEAP.root().parts();
    let mut at = root.first.get();
    let mut sum = 0u64;
    good!(each(0..1000, |_| {
        let Some(node) = HEAP.slot(at) else {
            return ControlFlow::Break(());
        };
        let node = node.parts();
        sum = sum.wrapping_add(node.value.get());
        at = node.next.get();
        ControlFlow::Continue(())
    }));
    check!(at.is_null());
    root.count.set(sum);
    Ok(())
}

#[syscall]
fn change() {
    done(
        2,
        if ATOMICS.get() != 0 {
            changed()
        } else {
            written()
        },
    );
}

/// Every change in one step, for each width.
#[inline(always)]
fn changed() -> Checked {
    let root = HEAP.root().parts();
    root.count.set(1 << 40);
    check!(root.count.fetch_add(2) == 1 << 40);
    check!(root.count.swap(u64::MAX) == (1 << 40) + 2);
    check!(root.count.compare_exchange(1, 2) == Err(u64::MAX));
    check!(root.count.compare_exchange(u64::MAX, 2) == Ok(u64::MAX));
    root.count.add(3);
    check!(root.count.get() == 5);

    root.small.set(u32::MAX);
    check!(root.small.fetch_add(2) == u32::MAX);
    check!(root.small.swap(0x8000_0000) == 1);
    check!(root.small.compare_exchange(1, 2) == Err(0x8000_0000));
    check!(root.small.compare_exchange(0x8000_0000, 2) == Ok(0x8000_0000));
    root.small.add(3);
    check!(root.small.get() == 5);

    // A neighbor, and a negative number.
    root.signed.set(-1);
    check!(root.signed.fetch_add(-1) == -1);
    check!(root.signed.swap(i32::MIN) == -2);
    check!(root.signed.compare_exchange(0, 1) == Err(i32::MIN));
    check!(root.signed.compare_exchange(i32::MIN, 7) == Ok(i32::MIN));
    check!(root.small.get() == 5);

    // The same calls work in any other map.
    let kept = some!(KEPT.slot(1));
    let node = ArenaPtr::from_address(8);
    check!(kept.swap(node).is_null());
    check!(kept.compare_exchange(ArenaPtr::null(), node) == Err(node));
    check!(kept.compare_exchange(node, ArenaPtr::null()) == Ok(node));
    Ok(())
}

/// What [`changed`] leaves behind, one plain write at a time.
#[inline(always)]
fn written() -> Checked {
    let root = HEAP.root().parts();
    root.count.set(5);
    root.small.set(5);
    root.signed.set(7);
    check!((root.count.get(), root.small.get(), root.signed.get()) == (5, 5, 7));
    Ok(())
}

#[syscall]
fn stray() {
    done(3, strayed());
}

/// Pointers to nothing.
#[inline(always)]
fn strayed() -> Checked {
    let root = HEAP.root_ptr();
    check!(HEAP.slot(ArenaPtr::<u64>::null()).is_none());
    check!(HEAP.slot(root.byte_add(1).cast::<u64>()).is_none());
    check!(HEAP.slot(root.byte_add(4).cast::<u64>()).is_none());
    check!(HEAP.slot(ArenaPtr::<u64>::from_address(1 << 32)).is_none());
    check!(HEAP.slot(root.byte_add(1).cast::<u8>()).is_some());

    // A page in the arena without memory, one behind it, and the hole before.
    let bare = root.byte_add(40 * PAGE.get()).cast::<u64>();
    let after = root.byte_add(64 * PAGE.get()).cast::<u64>();
    let before = ArenaPtr::<u64>::from_address(8);
    let mut wrong = 0;
    for pointer in [bare, after, before] {
        if let Some(place) = HEAP.slot(pointer) {
            place.set(9);
            wrong |= place.get();
        } else {
            wrong = 1;
        }
    }
    check!(wrong == 0);

    // The pointer to a member leads to the same place as the slot.
    HEAP.root().parts().count.set(77);
    let count = root.byte_add(offset_of!(Root, count) as u64).cast::<u64>();
    check!(some!(HEAP.slot(count)).get() == 77);
    Ok(())
}

#[syscall]
fn release() {
    done(4, released());
}

/// Free the page of the list that `build` made.
#[inline(always)]
fn released() -> Checked {
    let page = some!(KEPT.slot(0)).get();
    let first = some!(HEAP.slot(page)).parts();
    check!(first.value.get() == 1);
    HEAP.free_pages(page, 1);
    check!(first.value.get() == 0);
    Ok(())
}

#[syscall]
fn fill() {
    done(5, filled());
}

/// Use up a small arena.
#[inline(always)]
fn filled() -> Checked {
    let root = SMALL.root_ptr();
    check!(SMALL.root().get() == 0);
    check!(SMALL.reserve_pages(root, 1) == Err(-16));
    check!(SMALL.reserve_pages(root.byte_add(1), 1) == Err(-22));
    check!(SMALL.reserve_pages(root.byte_add(PAGE.get()), 4) == Err(-22));
    good!(SMALL.reserve_pages(root.byte_add(PAGE.get()), 1));

    check!(SMALL.allocate_pages::<u64>(0).is_none());
    check!(SMALL.allocate_pages::<u64>(3).is_none());
    let two: ArenaPtr<u64> = some!(SMALL.allocate_pages(2));
    check!(two == root.byte_add(2 * PAGE.get()));
    check!(SMALL.allocate_pages::<u64>(1).is_none());

    let last = some!(SMALL.slot(two.byte_add(2 * PAGE.get() - 8)));
    last.set(5);
    check!(last.get() == 5);

    // A pointer into the page frees all of it, and its new owner gets zeros.
    SMALL.free_pages(two.byte_add(2 * PAGE.get() - 8), 1);
    let again: ArenaPtr<u64> = some!(SMALL.allocate_pages(1));
    check!(again == two.byte_add(PAGE.get()));
    check!(last.get() == 0);
    last.set(6);
    SMALL.root().set(1);
    Ok(())
}
