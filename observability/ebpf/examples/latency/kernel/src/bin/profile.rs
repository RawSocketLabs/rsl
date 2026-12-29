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

/// Both stack results, the sample's weight and its instruction, as native words.
#[map]
static SAMPLES: Ring<[u64; 4]> = Ring::new(65536);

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
    word.cast_unsigned()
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
    let period = ctx.sample_period().unwrap_or(0);
    let ip = ctx.ip().unwrap_or(0);
    let sent = SAMPLES.send(&[addresses, builds, period, ip]);
    let _ = TOTALS.increment(if sent { 1 } else { 2 });
}
