//! Seven ways to count the same syscall in the test guest.
//! The host installs one hook at a time and checks its own counter.

#![no_std]
#![no_main]

use rsl_ebpf::producer::{Counters, ThreadFilter};
use rsl_ebpf::producer::{
    fentry, fexit, global, kernel_has, kprobe, kretprobe, map, raw_tp, syscall_enter, tp_btf,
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

#[syscall_enter(getpid)]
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
// (regs, id) as two native words. The number of getpid
// depends on the processor.
fn is_getpid(id: u64) -> bool {
    id == if kernel_has!(pt_regs.r15) { 39 } else { 172 }
}

#[raw_tp(sys_enter)]
fn raw(_regs: u64, id: u64) {
    if is_getpid(id) {
        mark(5);
    }
}

#[tp_btf(sys_enter)]
fn typed(_regs: u64, id: u64) {
    if is_getpid(id) {
        mark(6);
    }
}
