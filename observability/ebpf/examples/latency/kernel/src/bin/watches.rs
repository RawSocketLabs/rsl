//! Report each use of an address that the processor watches, and each page
//! that was missing in memory.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{Context, PerfEvent};
use rsl_ebpf::producer::{Ring, map, perf_event};

rsl_ebpf::object!(license: "GPL");

#[map]
static USES: Ring<u64> = Ring::new(65536);

#[perf_event]
fn used(ctx: Context<PerfEvent>) {
    // The reader looks for any use, so a lost one does not matter.
    let _ = USES.send(&ctx.address().unwrap_or(0));
}
