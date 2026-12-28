//! Report every attempt to run a program.

#![no_std]
#![no_main]

#[path = "../../../../execsnoop/event.rs"]
mod event;

use event::Exec;
use rsl_ebpf::Text;
use rsl_ebpf::producer::{Counters, Ring, UserPtr, command, map, pid_tgid, syscall_enter};

rsl_ebpf::object!(license: "GPL");

#[map]
static EVENTS: Ring<Exec> = Ring::new(256 * 1024);

/// Events that did not fit into the ring.
#[map]
static LOST: Counters = Counters::new(1);

#[syscall_enter(execve)]
fn exec(filename: UserPtr<u8>) {
    let event = Exec {
        identity: pid_tgid(),
        command: command(),
        filename: filename.read_text().unwrap_or(Text::empty()),
    };
    if !EVENTS.send(&event) {
        let _ = LOST.increment(0);
    }
}
