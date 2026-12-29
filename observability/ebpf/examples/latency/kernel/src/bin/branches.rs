//! Report the branches that the processor recorded before a sample, and
//! before a call of a function.

#![no_std]
#![no_main]

#[path = "../../../../branches/history.rs"]
mod history;

use history::History;
use rsl_ebpf::producer::context::{Context, PerfEvent, UProbe};
use rsl_ebpf::producer::{Ring, branch_snapshot, map, perf_event, uprobe_multi};

rsl_ebpf::object!(license: "GPL");

#[map]
static SAMPLES: Ring<History> = Ring::new(256 * 1024);

#[map]
static CALLS: Ring<History> = Ring::new(256 * 1024);

#[perf_event]
fn sample(ctx: Context<PerfEvent>) {
    if let Some(mut event) = SAMPLES.reserve() {
        event.count = match ctx.branches(&mut event.branches) {
            Ok(count) => count.into(),
            Err(errno) => errno,
        };
        event.submit();
    }
}

#[uprobe_multi]
fn call(_ctx: Context<UProbe>) {
    if let Some(mut event) = CALLS.reserve() {
        event.count = match branch_snapshot(&mut event.branches) {
            Ok(count) => count.into(),
            Err(errno) => errno,
        };
        event.submit();
    }
}
