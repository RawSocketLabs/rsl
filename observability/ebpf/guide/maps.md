# 4. Choose what to store

A counter answers “how many?” A timestamp pair answers “how long?”
The distinction determines what the producer writes and which failures
the host has to detect.

## Select the data path

| Question | Kernel side | Host side | Check before trusting the result |
|---|---|---|---|
| How many calls ran? | `Counters::new(1)` | `PerCpuCounters` and `counter(&calls, 0)` | Sum all possible CPUs after detaching. A failed lookup leaves the total unknown. |
| What happened at each edge? | `Ring::send` twice | `RingMap` and a single `Reader` | Account for both edges and each failed submission. |
| How long did each call take? | `HashMap<u64, u64>` plus one ring event | Decode one duration | Check for failures and entries left in the hash. |
| Which program handles the next event? | Tail-call slot | `ProgramTable` with a verified `ProgramFd` | Check the installed program ID and the fall-through path. |
| Which call paths are hot? | `StackTrace<32>` | [`StackTraces` and a symbol index](profiling.md) | Separate negative helper results from ID zero and keep the map alive until the last lookup. |

The [C fixture](../examples/guest/contracts.bpf.c) and
[host tests](../examples/guest/contracts.rs) demonstrate tail calls.
The [Rust profiler](profiling.md) demonstrates stack maps. Rust producer
wrappers also cover counters, fixed-width hashes and rings. Host adapters
support arrays, LRU hash byte operations and program arrays.
See [map operations](../DESIGN.md#host-operations) for exact access rules.

## Read a counter

Suppose an event runs once on CPU 0 and twice on CPU 1. Even if Linux
allows your reader to run only on CPU 0, the total is three. Use
`counter(&calls, 0)?` for that total. To see how the work is distributed,
allocate a slice once and pass it to `read` for every sample.

```rust,no_run
# #[cfg(feature = "loader")]
# fn sample(calls: &rsl_ebpf::loader::PerCpuCounters) -> std::io::Result<()> {
let mut values = vec![0; calls.cpus().len()];
calls.read(0, &mut values)?;
for (&cpu, &count) in calls.cpus().iter().zip(&values) {
    println!("CPU {cpu} observed {count} calls");
}
let total = rsl_ebpf::counters::total(values);
println!("total {total}");
# Ok(())
# }
```

`cpus()` lists **possible** CPUs in ascending ID order, including offline
ones. For IDs 0 and 3, `values[1]` belongs to CPU 3. To read just that CPU
use `calls.get(0, 3)?`. Both totals saturate at `u64::MAX`. A sample taken
while producers run can span several instants. To reconcile an exact test
count, stop the workload and detach first. Discard a failed sample.

The `loader` feature includes both Linux lookup paths. Linux 6.19 can
copy all slots into one buffer. Newer kernels can also select a single
CPU. If a sandbox blocks the CPU mask size check, the reader can use
only the single-CPU operation. See [how RSL sizes the buffer](../DESIGN.md#per-cpu-lookups).

## Watch one call travel through the ring

Install the [guest prerequisites](../README.md#run-the-example), then run both producers.

```sh
uv run --no-project python observability/ebpf/guest.py --observer-only
```

Two applications observe the same workload, one at a time.

| | `paired=0` · host pairing | `paired=1` · kernel pairing |
|---|---|---|
| Entry | Emit timestamp and phase 0 | Insert timestamp under the thread ID |
| Exit | Emit timestamp and phase 1 | Look up and delete the start, emit elapsed time |
| Expected submissions for 10,000 calls | 20,000 | 10,000 |
| Ring space per completed call | 2 × (8 header + 16 payload) = 48 bytes | 8 header + 8 payload = 16 bytes |
| Source | [Two edges](../examples/latency/kernel/src/main.rs) | [One duration](../examples/latency/kernel/src/bin/paired.rs) |

Both should report `dropped=0`. The [recorded trials](../benches/README.md#guest-results)
found host pairing cheaper per observed call on this workload. The kernel
variant spent less ring space and performed more map operations. Measure
both again before changing the pairing point for a different workload.

## Agree on the bytes

The edge producer sends two initialized, native-endian `u64` words.
The first is a monotonic timestamp in nanoseconds. The second is a phase.
Here is a complete host-side test with the `linux` feature.

```rust
use rsl_ebpf::testing;
use std::io;

fn edge(bytes: &[u8]) -> io::Result<(u64, u64)> {
    let (time, rest) = bytes.split_first_chunk::<8>()
        .ok_or_else(|| io::Error::other("missing timestamp"))?;
    let phase = rest.try_into().map_err(|_| io::Error::other("invalid phase width"))?;
    Ok((u64::from_ne_bytes(*time), u64::from_ne_bytes(phase)))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (mut tx, mut rx) = testing::ring(64 * 1024)?;
    for (time, phase) in [(100_u64, 0_u64), (112, 1)] {
        tx.push(&[time.to_ne_bytes(), phase.to_ne_bytes()].concat())?;
    }

    for expected in [(100, 0), (112, 1)] {
        let record = rx.read()?.ok_or("missing edge")?;
        assert_eq!(edge(record.data())?, expected);
        record.consume();
    }
    assert!(edge(&[0; 15]).is_err());
    assert!(edge(&[0; 17]).is_err());
    rx.publish();
    Ok(())
}
```

In an application `loader::Events` does this
[decoding and acknowledgment](bindings.md#read-events-as-values) for a
`Plain` struct. The interval here is 12 ns. The [complete report](../examples/latency/report.rs)
also rejects reversed phases, backwards time, missing pairs, extra records
and mismatched producer counters. The simple phase protocol assumes one
thread and non-nested calls. For multiple threads include a correlation key
in each event. For nested calls a thread ID alone cannot identify a pair.

For long-lived formats, define field widths, byte order and a version.
Avoid exposing Rust struct padding. The [ring header](../src/ring.rs)
belongs to the transport and is excluded from `record.data()`.

## Know what could be missing

- **Before the producer runs.** A disabled filter or a missed probe never
  reaches `Ring::send`. Keep an independent expected count in tests.
  Treat unavailable coverage counters as unknown.
- **Inside the producer.** A hash update or ring submission can fail.
  Record failures separately. A per-CPU increment is a load and store
  in these examples. Use it only where nested updates cannot be lost.
- **Inside the reader.** A busy record stops the walk. A discarded record
  advances the local cursor without delivering a payload. Publish a
  completed prefix even when it contains only discarded records.
- **At the destination.** A failed write before publication permits replay.
  A crash after storage and before publication can duplicate work. Use
  an idempotent destination or retain the identity of committed events.

A live `RingMap::reader` is unsafe because the caller must guarantee there
is exactly one consumer across descriptors, processes and pins. The
[fixture](../src/testing.rs) creates its own ring and hands you that
consumer directly. See [read and recover](../README.md#read-and-recover)
for fixed batches, shutdown and rollback.

[Previous · Hooks](hooks.md) · [Next · Objects](objects.md) · [Glossary](terms.md)
