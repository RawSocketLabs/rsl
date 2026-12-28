//! Count this thread's explicit getpid calls. Zero keeps the program idle.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use rsl_ebpf::producer::{Counters, pid_tgid};

#[unsafe(no_mangle)]
#[unsafe(link_section = "license")]
static LICENSE: [u8; 4] = *b"GPL\0";

#[unsafe(no_mangle)]
#[unsafe(link_section = "maps")]
static CALLS: Counters = Counters::new(1);

#[unsafe(no_mangle)]
static OWNER: u64 = 0;

#[unsafe(no_mangle)]
#[unsafe(link_section = "tracepoint/syscalls/sys_enter_getpid")]
pub extern "C" fn count(_: *const u8) -> u32 {
    // SAFETY: OWNER is initialized, patched before load and frozen.
    // The volatile read keeps the compiler from substituting zero.
    let owner = unsafe { (&raw const OWNER).read_volatile() };
    if owner != 0 && owner == pid_tgid() {
        // Slot zero exists and this thread cannot nest this syscall.
        let _ = CALLS.increment(0);
    }
    0
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
