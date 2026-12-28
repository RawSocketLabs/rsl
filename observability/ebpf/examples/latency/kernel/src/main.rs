//! Observe only the configured thread's explicit getpid calls.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use rsl_ebpf::producer::{Counters, Ring, monotonic_ns, pid_tgid};

#[unsafe(no_mangle)]
#[unsafe(link_section = "license")]
static LICENSE: [u8; 4] = *b"GPL\0";

#[unsafe(no_mangle)]
#[unsafe(link_section = "maps")]
static EVENTS: Ring = Ring::new(64 * 1024);

#[unsafe(no_mangle)]
#[unsafe(link_section = "maps")]
static COUNTS: Counters = Counters::new(2);

/// Zero disables collection. Userspace supplies the full thread identity.
#[unsafe(no_mangle)]
static OWNER: u64 = 0;

#[inline(never)]
fn emit(phase: u64) -> u32 {
    // SAFETY: This initialized global is patched before load and frozen.
    // Volatile access prevents folding the disabled default into the code.
    let owner = unsafe { (&raw const OWNER).read_volatile() };
    if owner == 0 || owner != pid_tgid() {
        return 0;
    }
    let mut event = [0; 16];
    event[..8].copy_from_slice(&monotonic_ns().to_ne_bytes());
    event[8..].copy_from_slice(&phase.to_ne_bytes());
    let submitted = EVENTS.output(&event);
    let _ = COUNTS.increment(u32::from(!submitted));
    0
}

#[unsafe(no_mangle)]
#[unsafe(link_section = "tracepoint/syscalls/sys_enter_getpid")]
pub extern "C" fn enter(_: *const u8) -> u32 {
    emit(0)
}

#[unsafe(no_mangle)]
#[unsafe(link_section = "tracepoint/syscalls/sys_exit_getpid")]
pub extern "C" fn leave(_: *const u8) -> u32 {
    emit(1)
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
