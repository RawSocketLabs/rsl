//! Programs with a signature, and two programs that name a map which only one
//! of them may use.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{Context, Syscall};
use rsl_ebpf::producer::{Array, Global, HashMap, global, map, syscall};

rsl_ebpf::object!(license: "GPL");

/// A change of this number invalidates the signature. Its section is not a
/// multiple of eight bytes long.
#[global]
static STEP: Global<u32> = Global::new(5);

#[map]
static TOTAL: Array<u64> = Array::new(1);

#[map]
static VAULT: HashMap<u32, u64> = HashMap::new(4);

/// Uses two maps: the section of `STEP`, and `TOTAL`.
#[syscall]
fn advance(_ctx: Context<Syscall>) -> i32 {
    let total = TOTAL.get(0).unwrap_or(0) + u64::from(STEP.get());
    if TOTAL.set(0, &total).is_err() {
        return -1;
    }
    total as i32
}

/// Uses no map.
#[syscall]
fn answer(_ctx: Context<Syscall>) -> i32 {
    42
}

#[syscall]
fn reader(_ctx: Context<Syscall>) -> i32 {
    VAULT.get(&1).unwrap_or(0) as i32
}

#[syscall]
fn thief(_ctx: Context<Syscall>) -> i32 {
    VAULT.get(&1).unwrap_or(0) as i32 + 1
}
