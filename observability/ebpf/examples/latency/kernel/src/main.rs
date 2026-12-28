//! Observe only the configured thread's explicit getpid calls.

#![no_std]
#![no_main]

use rsl_ebpf::producer::{Counters, Ring, ThreadFilter};
use rsl_ebpf::producer::{global, map, monotonic_ns, syscall_enter, syscall_exit};

rsl_ebpf::object!(license: "GPL");

/// Kernel time and phase of each call, zero for entry and one for exit.
#[map]
static EVENTS: Ring<[u64; 2]> = Ring::new(64 * 1024);

/// Sent and lost events respectively.
#[map]
static COUNTS: Counters = Counters::new(2);

/// Disables collection until userspace supplies the full thread identity.
#[global]
static OWNER: ThreadFilter = ThreadFilter::disabled();

#[inline(never)]
fn emit(phase: u64) {
    if OWNER.is_current() {
        let sent = EVENTS.send(&[monotonic_ns(), phase]);
        let _ = COUNTS.increment(u32::from(!sent));
    }
}

#[syscall_enter(getpid)]
fn enter() {
    emit(0);
}

#[syscall_exit(getpid)]
fn leave() {
    emit(1);
}
