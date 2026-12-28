//! Count this thread's explicit getpid calls.

#![no_std]
#![no_main]

use rsl_ebpf::producer::{Counters, ThreadFilter};
use rsl_ebpf::producer::{global, map, tracepoint};

rsl_ebpf::object!(license: "GPL");

#[map]
static CALLS: Counters = Counters::new(1);

/// The host sets this before loading. Until then nothing is counted.
#[global]
static OWNER: ThreadFilter = ThreadFilter::disabled();

#[tracepoint("syscalls/sys_enter_getpid")]
fn count() {
    if OWNER.is_current() {
        // Slot zero exists and this thread cannot nest this syscall.
        let _ = CALLS.increment(0);
    }
}
