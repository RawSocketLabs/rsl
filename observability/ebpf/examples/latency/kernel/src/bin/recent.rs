//! Rings that keep the newest events. The host reads them late, and also
//! while a program writes.

#![no_std]
#![no_main]

use core::ops::ControlFlow;

use rsl_ebpf::producer::{Array, Ring, map, repeat, syscall};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[allow(unused_macros)]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};

rsl_ebpf::object!(license: "GPL");

#[map]
static HISTORY: Ring<u64> = Ring::overwriting(4096);

/// The number of the next record in `MIXED`.
#[map]
static NEXT: Array<u64> = Array::new(1);

#[map]
static MIXED: Ring<[u8]> = Ring::overwriting(4096);

#[syscall]
fn fill() {
    done(0, count());
}

#[inline(always)]
fn count() -> Checked {
    // Four times as many events as there is room for.
    let events = (HISTORY.capacity() / 4) as u32;
    let sent = good!(repeat(events, |number| {
        if HISTORY.send(&number.into()) {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    }));
    check!(sent == events);

    // One event less than there is room for, since Linux keeps a byte free.
    let full = HISTORY.capacity() - 16;
    check!(HISTORY.unread() == full);
    let unused = some!(HISTORY.reserve());
    check!(HISTORY.unread() == full);
    drop(unused);
    Ok(())
}

#[syscall]
fn signal() {
    done(
        1,
        if HISTORY.send(&7) {
            Ok(())
        } else {
            Err(line!().into())
        },
    );
}

/// Write records of one to 16 words that all hold the record's number.
#[syscall]
fn pour() {
    done(2, write());
}

#[inline(always)]
fn write() -> Checked {
    let mut failed = 0;
    let runs = good!(repeat(500, |_| match record() {
        Ok(()) => ControlFlow::Continue(()),
        Err(at) => {
            failed = at;
            ControlFlow::Break(())
        }
    }));
    if failed != 0 {
        return Err(failed);
    }
    check!(runs == 500);
    Ok(())
}

#[inline(always)]
fn record() -> Checked {
    let next = some!(NEXT.slot(0));
    let number = next.get();
    next.set(number + 1);
    let words = (number & 15) as u32 + 1;
    good!(MIXED.send_with(words * 8, |record| {
        for word in 0..16 {
            if word < words {
                record.write(u64::from(word * 8), &number)?;
            }
        }
        Ok(())
    }));
    Ok(())
}
