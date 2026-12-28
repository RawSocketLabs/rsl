//! A stateful alternative to shipping separate entry and exit records.
//! One thread owns its private key for the lifetime of the experiment.

#![no_std]
#![no_main]

use rsl_ebpf::maps::Update;
use rsl_ebpf::producer::{Counters, HashMap, Ring, ThreadFilter};
use rsl_ebpf::producer::{global, map, monotonic_ns, pid_tgid, tracepoint};

rsl_ebpf::object!(license: "GPL");

/// Entry time of the call in progress, by thread.
#[map]
static STARTS: HashMap<u64, u64> = HashMap::new(1);

/// Duration of each completed call in nanoseconds.
#[map]
static EVENTS: Ring<u64> = Ring::new(64 * 1024);

/// Successful output, failed output and pairing errors respectively.
#[map]
static COUNTS: Counters = Counters::new(3);

#[global]
static OWNER: ThreadFilter = ThreadFilter::disabled();

#[tracepoint("syscalls/sys_enter_getpid")]
fn enter() {
    if OWNER.is_current()
        && STARTS
            .update(&pid_tgid(), &monotonic_ns(), Update::Insert)
            .is_err()
    {
        let _ = COUNTS.increment(2);
    }
}

#[tracepoint("syscalls/sys_exit_getpid")]
fn leave() {
    if !OWNER.is_current() {
        return;
    }
    let end = monotonic_ns();
    let thread = pid_tgid();

    // A thread cannot be in two getpid calls at once, so only its own entry
    // hook writes this key.
    if let Some(start) = STARTS.get(&thread)
        && STARTS.delete(&thread).is_ok()
    {
        let sent = EVENTS.send(&end.wrapping_sub(start));
        let _ = COUNTS.increment(u32::from(!sent));
    } else {
        let _ = COUNTS.increment(2);
    }
}
