//! Sample an application-owned worker and send two signed stack results.
//! The ring carries IDs only. The host resolves frames after detaching.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use rsl_ebpf::producer::{Counters, Ring, StackTrace, ThreadFilter};
use rsl_ebpf::stack::{Format, Id, Space};

rsl_ebpf::license!("GPL");
rsl_ebpf::map!(static ADDRESSES: StackTrace<32> = StackTrace::new(8192, Format::Addresses));
rsl_ebpf::map!(static BUILDS: StackTrace<32> = StackTrace::new(8192, Format::BuildIds));
rsl_ebpf::map!(static SAMPLES: Ring = Ring::new(65536));
rsl_ebpf::map!(static TOTALS: Counters = Counters::new(3));
rsl_ebpf::global!(static OWNER: ThreadFilter = ThreadFilter::disabled());
rsl_ebpf::global!(static SKIP: u32 = 0);

fn encode(result: Result<Id, i64>) -> [u8; 8] {
    match result {
        Ok(id) => i64::from(id.get()),
        Err(errno) => errno,
    }
    .to_le_bytes()
}

rsl_ebpf::program!(
    perf_event fn sample(ctx) {
        if !OWNER.is_current() {
            return 0;
        }

        // SAFETY: SKIP is a frozen, initialized u32. The negative test
        // deliberately skips more frames than the guest can supply.
        let skip = unsafe { (&raw const SKIP).read_volatile() }.to_le_bytes()[0];
        let _ = TOTALS.increment(0);
        let mut record = [0; 24];

        record[..8].copy_from_slice(&encode(ctx.stack_id(&ADDRESSES, Space::User, skip)));
        record[8..16].copy_from_slice(&encode(ctx.stack_id(&BUILDS, Space::User, skip)));

        // SAFETY: This example runs only on the x86-64 guest.
        let period = unsafe { ctx.x86_sample_period() };
        record[16..].copy_from_slice(&period.to_le_bytes());
        let _ = TOTALS.increment(if SAMPLES.output(&record) { 1 } else { 2 });
        0
    }
);

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
