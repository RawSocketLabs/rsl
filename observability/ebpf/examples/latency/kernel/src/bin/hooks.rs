//! Seven ways to count the same syscall in the x86-64 test guest.
//! The host installs one hook at a time and checks its own counter.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{BtfTracePoint, Context, RawTracePoint};
use rsl_ebpf::producer::{Counters, ThreadFilter};
use rsl_ebpf::producer::{
    fentry, fexit, global, kprobe, kretprobe, map, raw_tp, tp_btf, tracepoint,
};

rsl_ebpf::object!(license: "GPL");

#[map]
static CALLS: Counters = Counters::new(7);

#[global]
static OWNER: ThreadFilter = ThreadFilter::disabled();

fn mark(index: u32) {
    if OWNER.is_current() {
        // Only our single thread's non-nested getpid calls reach this point.
        let _ = CALLS.increment(index);
    }
}

#[tracepoint("syscalls/sys_enter_getpid")]
fn event() {
    mark(0);
}

// The host picks the traced function for the next four, because its name
// depends on the architecture.
#[fentry]
fn entry() {
    mark(1);
}

#[fexit]
fn exit() {
    mark(2);
}

#[kprobe]
fn probe() {
    mark(3);
}

#[kretprobe]
fn returned() {
    mark(4);
}

// Both remaining hooks run on *every* syscall. Linux sys_enter supplies
// (regs, id) as two native words. Syscall 39 is getpid on x86-64.
const GETPID: u64 = 39;

#[raw_tp("sys_enter")]
fn raw(ctx: Context<RawTracePoint>) {
    // SAFETY: sys_enter has two arguments, the second its syscall number.
    if unsafe { ctx.arg(1) } == GETPID {
        mark(5);
    }
}

#[tp_btf("sys_enter")]
fn typed(ctx: Context<BtfTracePoint>) {
    // SAFETY: The BTF form of sys_enter has the same two arguments.
    if unsafe { ctx.arg(1) } == GETPID {
        mark(6);
    }
}
