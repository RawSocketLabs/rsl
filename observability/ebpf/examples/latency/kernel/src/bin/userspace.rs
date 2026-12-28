//! Observe one guest-owned System V function. Only count arguments that
//! agree with the test contract. No string or user memory access is needed.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use rsl_ebpf::producer::x86_64::Register;
use rsl_ebpf::producer::{Counters, ThreadFilter, attach_cookie};

#[unsafe(no_mangle)]
#[unsafe(link_section = "license")]
static LICENSE: [u8; 4] = *b"GPL\0";

#[unsafe(no_mangle)]
#[unsafe(link_section = "maps")]
static CALLS: Counters = Counters::new(6);

#[unsafe(no_mangle)]
static OWNER: ThreadFilter = ThreadFilter::disabled();

fn selected() -> bool {
    if OWNER.is_current() {
        return true;
    }

    // A diagnostic count for the sibling-thread test, with no event data.
    let _ = CALLS.increment(4);
    false
}

fn record(slot: u32, valid: bool) -> u32 {
    let index = if valid { slot } else { 5 };
    let _ = CALLS.increment(index);
    0
}

/// # Safety
///
/// Attach to the x86-64 fixture taking one integer in RDI.
#[unsafe(no_mangle)]
#[unsafe(link_section = "uprobe")]
pub unsafe extern "C" fn enter(ctx: *const u64) -> u32 {
    if !selected() {
        return 0;
    }

    // SAFETY: The fixture's first argument is the RDI slot.
    record(0, unsafe { Register::Rdi.read(ctx) } == 41)
}

/// # Safety
///
/// Attach to the return from that fixture, which returns its result in RAX.
#[unsafe(no_mangle)]
#[unsafe(link_section = "uretprobe")]
pub unsafe extern "C" fn leave(ctx: *const u64) -> u32 {
    if !selected() {
        return 0;
    }

    // SAFETY: The fixture's integer result is the RAX slot.
    record(1, unsafe { Register::Rax.read(ctx) } == 42)
}

/// # Safety
///
/// Attach only to the two checked x86-64 application markers.
#[unsafe(no_mangle)]
#[unsafe(link_section = "usdt")]
pub unsafe extern "C" fn phase(ctx: *const u64) -> u32 {
    if !selected() {
        return 0;
    }

    // SAFETY: This is the unmodified USDT context. The host verified
    // the register expression separately at each cookie.
    unsafe {
        match attach_cookie(ctx.cast()) {
            1 => record(2, Register::Rdi.read(ctx) == 41),
            2 => record(3, Register::Rsi.read(ctx) == 42),
            _ => record(5, false),
        }
    }
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
