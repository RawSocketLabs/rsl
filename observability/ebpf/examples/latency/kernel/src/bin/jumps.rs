//! Programs built with the newest instructions: jump tables, signed division,
//! loads that extend the sign, and atomic loads and stores with an order.

#![no_std]
#![no_main]

use core::sync::atomic::AtomicU64;
use core::sync::atomic::Ordering::{Acquire, Release};

use rsl_ebpf::producer::{Array, map, syscall};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[allow(unused_macros)]
#[path = "../checks.rs"]
mod checks;
#[path = "../choice.rs"]
mod choice;

use checks::{Checked, done};
use choice::{CASES, choose};

rsl_ebpf::object!(license: "GPL");

/// The case for each call, from the host.
#[map]
static ASKED: Array<u64> = Array::new(CASES);

/// For each call what `choose` returned, then what it left in its state.
#[map]
static ANSWERS: Array<u64> = Array::new(2 * CASES);

#[map]
static SIGNED: Array<i64> = Array::new(4);

static FLAG: AtomicU64 = AtomicU64::new(0);

/// The table is in a function of its own, which both programs call.
#[inline(never)]
fn apart(case: u64, state: &mut u64) -> u64 {
    choose(case, state)
}

#[inline(always)]
fn answer(choose: impl Fn(u64, &mut u64) -> u64) -> Checked {
    for index in 0..CASES {
        let case = some!(ASKED.slot(index)).get();
        let mut state = 1000 + u64::from(index);
        let result = choose(case, &mut state);
        some!(ANSWERS.slot(2 * index)).set(result);
        some!(ANSWERS.slot(2 * index + 1)).set(state);
    }
    Ok(())
}

#[syscall]
fn within() {
    done(0, answer(choose));
}

#[syscall]
fn called() {
    done(1, answer(apart));
}

#[syscall]
fn both() {
    done(2, compared());
}

/// Two tables in one program, one of them in its own function.
#[inline(always)]
fn compared() -> Checked {
    let case = some!(ASKED.slot(0)).get();
    let mut state = 1000;
    let result = choose(case, &mut state);
    some!(ANSWERS.slot(0)).set(result);
    some!(ANSWERS.slot(1)).set(state);

    let mut state = 1000;
    let result = apart(case, &mut state);
    some!(ANSWERS.slot(2)).set(result);
    some!(ANSWERS.slot(3)).set(state);
    Ok(())
}

#[syscall]
fn signed() {
    done(3, divided());
}

#[inline(always)]
fn divided() -> Checked {
    let a = some!(SIGNED.slot(0)).get();
    let b = some!(SIGNED.slot(1)).get();
    check!(b != 0 && b != -1);
    some!(SIGNED.slot(2)).set(a / b);
    some!(SIGNED.slot(3)).set(a % b);

    let short = (a as i16, a as i32);
    check!(i64::from(short.0) == a && i64::from(short.1) == a);
    Ok(())
}

#[syscall]
fn ordered() {
    done(4, published());
}

#[inline(always)]
fn published() -> Checked {
    FLAG.store(7, Release);
    check!(FLAG.load(Acquire) == 7);
    Ok(())
}
