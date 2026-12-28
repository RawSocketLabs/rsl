//! Observe one guest-owned System V function. Only count arguments that
//! agree with the test contract. No string or user memory access is needed.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{Context, UProbe, URetProbe, Usdt};
use rsl_ebpf::producer::x86_64::Register;
use rsl_ebpf::producer::{Counters, ThreadFilter};
use rsl_ebpf::producer::{global, map, uprobe, uretprobe, usdt};

rsl_ebpf::object!(license: "GPL");

#[map]
static CALLS: Counters = Counters::new(6);

#[global]
static OWNER: ThreadFilter = ThreadFilter::disabled();

fn selected() -> bool {
    if OWNER.is_current() {
        return true;
    }

    // A diagnostic count for the sibling-thread test, with no event data.
    let _ = CALLS.increment(4);
    false
}

fn record(slot: u32, valid: bool) {
    let index = if valid { slot } else { 5 };
    let _ = CALLS.increment(index);
}

#[uprobe]
fn enter(ctx: Context<UProbe>) {
    if selected() {
        // SAFETY: The guest is x86-64. RDI holds the first argument.
        record(0, unsafe { ctx.x86_register(Register::Rdi) } == 41);
    }
}

#[uretprobe]
fn leave(ctx: Context<URetProbe>) {
    if selected() {
        // SAFETY: The guest is x86-64. RAX holds the integer result.
        record(1, unsafe { ctx.x86_register(Register::Rax) } == 42);
    }
}

#[usdt]
fn phase(ctx: Context<Usdt>) {
    if !selected() {
        return;
    }

    // SAFETY: The guest is x86-64. The host verified the register
    // expression separately at each cookie.
    unsafe {
        match ctx.cookie() {
            1 => record(2, ctx.x86_register(Register::Rdi) == 41),
            2 => record(3, ctx.x86_register(Register::Rsi) == 42),
            _ => record(5, false),
        }
    }
}
