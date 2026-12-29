//! Rings that keep the newest events. The host reads them late, and also
//! while a program writes.

#![no_std]
#![no_main]

use rsl_ebpf::producer::{Array, Ring, map, syscall};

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

/// The next number for `HISTORY`.
#[map]
static SENT: Array<u64> = Array::new(1);

/// The number of the next record in `MIXED`.
#[map]
static NEXT: Array<u64> = Array::new(1);

#[map]
static MIXED: Ring<[u8]> = Ring::overwriting(4096);

/// Send the next 64 numbers. Linux for some processors has no callbacks, so
/// this is a loop, and the host runs it as often as it needs.
#[syscall]
fn fill() {
    done(0, count());
}

#[inline(always)]
fn count() -> Checked {
    let sent = some!(SENT.slot(0));
    for _ in 0..64 {
        check!(HISTORY.send(&sent.get()));
        sent.set(sent.get() + 1);
    }
    Ok(())
}

/// What a ring says that is full.
#[syscall]
fn full() {
    done(3, unread());
}

#[inline(always)]
fn unread() -> Checked {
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
    for _ in 0..50 {
        record()?;
    }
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
