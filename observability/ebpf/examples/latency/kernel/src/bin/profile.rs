//! Sample an application-owned worker and send two signed stack results.
//! The ring carries IDs only. The host resolves frames after detaching.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use rsl_ebpf::producer::x86_64::sample_period;
use rsl_ebpf::producer::{Counters, Ring, StackTrace, ThreadFilter};
use rsl_ebpf::stack::{Format, Id, Space};

#[unsafe(no_mangle)]
#[unsafe(link_section = "license")]
static LICENSE: [u8; 4] = *b"GPL\0";

#[unsafe(no_mangle)]
#[unsafe(link_section = "maps")]
static ADDRESSES: StackTrace<32> = StackTrace::new(8192, Format::Addresses);

#[unsafe(no_mangle)]
#[unsafe(link_section = "maps")]
static BUILDS: StackTrace<32> = StackTrace::new(8192, Format::BuildIds);

#[unsafe(no_mangle)]
#[unsafe(link_section = "maps")]
static SAMPLES: Ring = Ring::new(65536);

#[unsafe(no_mangle)]
#[unsafe(link_section = "maps")]
static TOTALS: Counters = Counters::new(3);

#[unsafe(no_mangle)]
static OWNER: ThreadFilter = ThreadFilter::disabled();

#[unsafe(no_mangle)]
static SKIP: u32 = 0;

fn encode(result: Result<Id, i64>) -> [u8; 8] {
    match result {
        Ok(id) => i64::from(id.get()),
        Err(errno) => errno,
    }
    .to_le_bytes()
}

/// # Safety
///
/// Pass the kernel-supplied perf-event context directly to both helpers.
#[unsafe(no_mangle)]
#[unsafe(link_section = "perf_event")]
pub unsafe extern "C" fn sample(ctx: *const u8) -> u32 {
    if !OWNER.is_current() {
        return 0;
    }

    // SAFETY: SKIP is a frozen, initialized u32. The negative test
    // deliberately skips more frames than the guest can supply.
    let skip = unsafe { (&raw const SKIP).read_volatile() }.to_le_bytes()[0];
    let _ = TOTALS.increment(0);
    let mut record = [0; 24];

    // SAFETY: Both captures use the unmodified perf-event context.
    unsafe {
        record[..8].copy_from_slice(&encode(ADDRESSES.capture(ctx, Space::User, skip)));
        record[8..16].copy_from_slice(&encode(BUILDS.capture(ctx, Space::User, skip)));
        record[16..].copy_from_slice(&sample_period(ctx.cast()).to_le_bytes());
    }
    let _ = TOTALS.increment(if SAMPLES.output(&record) { 1 } else { 2 });
    0
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
