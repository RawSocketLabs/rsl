//! Sample an application-owned worker and send two signed stack results.
//! The ring carries IDs only. The host resolves frames after detaching.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{Context, PerfEvent};
use rsl_ebpf::producer::{Counters, Global, Ring, StackTrace, ThreadFilter};
use rsl_ebpf::producer::{global, map, perf_event};
use rsl_ebpf::stack::{Format, Id, Space};

rsl_ebpf::object!(license: "GPL");

#[map]
static ADDRESSES: StackTrace<32> = StackTrace::new(8192, Format::Addresses);

#[map]
static BUILDS: StackTrace<32> = StackTrace::new(8192, Format::BuildIds);

/// Both stack results and the sample's weight, as little-endian words.
#[map]
static SAMPLES: Ring<[u64; 3]> = Ring::new(65536);

#[map]
static TOTALS: Counters = Counters::new(3);

#[global]
static OWNER: ThreadFilter = ThreadFilter::disabled();

/// Leaf frames to leave out. The negative test deliberately skips more
/// frames than the guest can supply.
#[global]
static SKIP: Global<u32> = Global::new(0);

/// A stack ID, or the helper's negative error, as one signed word.
fn encode(result: Result<Id, i64>) -> u64 {
    let word = match result {
        Ok(id) => i64::from(id.get()),
        Err(errno) => errno,
    };
    word.cast_unsigned().to_le()
}

#[perf_event]
fn sample(ctx: Context<PerfEvent>) {
    if !OWNER.is_current() {
        return;
    }
    let skip = SKIP.get().to_le_bytes()[0];
    let _ = TOTALS.increment(0);
    let addresses = encode(ctx.stack_id(&ADDRESSES, Space::User, skip));
    let builds = encode(ctx.stack_id(&BUILDS, Space::User, skip));

    // SAFETY: This example runs only on the x86-64 guest.
    let period = unsafe { ctx.x86_sample_period() };
    let sent = SAMPLES.send(&[addresses, builds, period.to_le()]);
    let _ = TOTALS.increment(if sent { 1 } else { 2 });
}
