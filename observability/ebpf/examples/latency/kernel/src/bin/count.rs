//! Count this thread's explicit getpid calls. Zero keeps the program idle.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use rsl_ebpf::producer::{Counters, ThreadFilter};

rsl_ebpf::license!("GPL");
rsl_ebpf::map!(static CALLS: Counters = Counters::new(1));
rsl_ebpf::global!(static OWNER: ThreadFilter = ThreadFilter::disabled());

rsl_ebpf::program!(
    tracepoint fn count(_event) {
        if OWNER.is_current() {
            // Slot zero exists and this thread cannot nest this syscall.
            let _ = CALLS.increment(0);
        }
        0
    }
);

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
