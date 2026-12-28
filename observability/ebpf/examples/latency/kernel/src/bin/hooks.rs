//! Seven ways to count the same syscall in the x86-64 test guest.
//! The host installs one hook at a time and checks its own counter.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use rsl_ebpf::producer::{Counters, pid_tgid};

#[unsafe(no_mangle)]
#[unsafe(link_section = "license")]
static LICENSE: [u8; 4] = *b"GPL\0";

#[unsafe(no_mangle)]
#[unsafe(link_section = "maps")]
static CALLS: Counters = Counters::new(7);

#[unsafe(no_mangle)]
static OWNER: u64 = 0;

fn mark(index: u32) -> u32 {
    // SAFETY: OWNER is initialized, patched before load and frozen.
    let owner = unsafe { (&raw const OWNER).read_volatile() };
    if owner != 0 && owner == pid_tgid() {
        // Only our single thread's non-nested getpid calls reach this point.
        let _ = CALLS.increment(index);
    }
    0
}

#[unsafe(no_mangle)]
#[unsafe(link_section = "tracepoint/syscalls/sys_enter_getpid")]
pub extern "C" fn event(_: *const u8) -> u32 {
    mark(0)
}

#[unsafe(no_mangle)]
#[unsafe(link_section = "fentry")]
pub extern "C" fn entry(_: *const u8) -> u32 {
    mark(1)
}

#[unsafe(no_mangle)]
#[unsafe(link_section = "fexit")]
pub extern "C" fn exit(_: *const u8) -> u32 {
    mark(2)
}

#[unsafe(no_mangle)]
#[unsafe(link_section = "kprobe")]
pub extern "C" fn probe(_: *const u8) -> u32 {
    mark(3)
}

#[unsafe(no_mangle)]
#[unsafe(link_section = "kretprobe")]
pub extern "C" fn returned(_: *const u8) -> u32 {
    mark(4)
}

// Both remaining hooks run on *every* syscall. Linux sys_enter supplies
// (regs, id) as two native words. Syscall 39 is getpid on x86-64.
const GETPID: u64 = 39;

/// # Safety
///
/// Attach only to sys_enter, whose second argument is the syscall number.
#[unsafe(no_mangle)]
#[unsafe(link_section = "raw_tp/sys_enter")]
pub unsafe extern "C" fn raw(args: *const u64) -> u32 {
    // SAFETY: The caller supplies the two-word sys_enter argument list.
    if unsafe { args.add(1).read() } == GETPID {
        mark(5);
    }
    0
}

/// # Safety
///
/// Attach only to the BTF sys_enter target with the same two arguments.
#[unsafe(no_mangle)]
#[unsafe(link_section = "tp_btf/sys_enter")]
pub unsafe extern "C" fn typed(args: *const u64) -> u32 {
    // SAFETY: The second sys_enter argument is an aligned 64-bit slot.
    if unsafe { args.add(1).read() } == GETPID {
        mark(6);
    }
    0
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
