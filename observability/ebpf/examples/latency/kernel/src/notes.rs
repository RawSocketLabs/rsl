//! What a guest test's programs leave behind for the host: how often each
//! ran and the last value that it noted.

use rsl_ebpf::producer::{Counters, HashMap, Update, map};

#[map]
static CALLS: Counters = Counters::new(64);

#[map]
static LAST: HashMap<u32, u64> = HashMap::new(64);

/// Count one call of the program that owns `slot` and keep a value.
pub fn note(slot: u32, value: u64) {
    // The host waits for the count, so the value comes first.
    let _ = LAST.update(&slot, &value, Update::Any);
    let _ = CALLS.increment(slot);
}
