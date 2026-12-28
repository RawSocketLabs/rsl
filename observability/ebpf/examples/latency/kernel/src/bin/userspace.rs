//! Observe one guest-owned System V function. Only count arguments that
//! agree with the test contract. No string or user memory access is needed.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use rsl_ebpf::producer::x86_64::Register;
use rsl_ebpf::producer::{Counters, ThreadFilter};

rsl_ebpf::license!("GPL");
rsl_ebpf::map!(static CALLS: Counters = Counters::new(6));
rsl_ebpf::global!(static OWNER: ThreadFilter = ThreadFilter::disabled());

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

rsl_ebpf::program!(
    uprobe fn enter(ctx) {
        if !selected() {
            return 0;
        }

        // SAFETY: The fixture's first argument is the RDI slot.
        record(0, unsafe { Register::Rdi.read(ctx.as_ptr().cast()) } == 41)
    }
);

rsl_ebpf::program!(
    uretprobe fn leave(ctx) {
        if !selected() {
            return 0;
        }

        // SAFETY: The fixture's integer result is the RAX slot.
        record(1, unsafe { Register::Rax.read(ctx.as_ptr().cast()) } == 42)
    }
);

rsl_ebpf::program!(
    usdt fn phase(ctx) {
        if !selected() {
            return 0;
        }

        // SAFETY: This is the unmodified USDT context. The host verified
        // the register expression separately at each cookie.
        unsafe {
            match ctx.cookie() {
                1 => record(2, Register::Rdi.read(ctx.as_ptr().cast()) == 41),
                2 => record(3, Register::Rsi.read(ctx.as_ptr().cast()) == 42),
                _ => record(5, false),
            }
        }
    }
);

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
