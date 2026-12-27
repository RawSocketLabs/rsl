# rsl-ebpf

Build Linux observability tools with typed kernel layouts, checked object
bindings, owned links and replayable ring reads. The default build uses only
`core` and `alloc`. The Linux interfaces and the Aya loader are opt-in.

| Feature | What it adds |
|---|---|
| Default | Scalar overrides, map contracts, ring framing, counter arithmetic and the two-slot switch protocol |
| `btf` | RSL's borrowed BTF reader and a resolver for typed field groups |
| `linux` | Mapped arrays, ring readers, position observers and readiness polling |
| `aya` | Linux support, ELF inspection, verification and attachment, typed maps, program inspection and pinned link recovery |

Within RSL, use the workspace dependency or enable `ebpf` on the
[facade](../../rsl/README.md) for `rsl::ebpf` with the
[borrowed BTF codec](../../codecs/btf/README.md). The facade features
`ebpf-linux` and `ebpf-aya` add the corresponding adapters.
The portable core and Linux mappings target Rust 1.85. Aya 0.14 requires
Rust 1.87 or newer.

Outside the workspace, depend on this unpublished package at a reviewed
RSL revision. A direct dependency lets a Linux reader omit both BTF and Aya.

```toml
[dependencies]
rsl-ebpf = { git = "https://github.com/RawSocketLabs/rsl.git", rev = "<commit>", features = ["linux"] }
```

## Start offline

Run the inspector against a relocatable BPF ELF built for either byte order.
It lists programs, maps and exported read-only symbols in name order without
loading the object or displaying bound values.

```sh
cargo run --locked -p rsl-ebpf --features aya --example inspect -- "$OBJECT"
```

1. Parse the target BTF and select its pointer size. Use
   `btf.unique_struct("tty_struct")?.member("index")?.integer::<i32>()?`
   for a single field. Use [`Resolver::checked`](src/layout.rs) to validate
   groups of fields against the same index. A rejected group returns the
   offending binding and the cause. Independent groups can still resolve.
2. Combine the successful groups with [`Globals::extend`](src/globals.rs).
   Matching values coalesce. A conflict in either width or value leaves the
   previous plan intact. A zero offset is valid unless the consumer reserves it.
3. Call `Image::parse(bytes)?.validate(&globals)?` before changing pins.
   Names, definition, section, extents, width, overlap and native byte order
   are checked. Request `inventory()` separately to decode the programs and
   the legacy, BTF-defined and internal maps.
4. Before reusing a map, compare its actual kernel metadata with `Spec::check`.
   `Capacity::Existing` relaxes only the entry count. The application still
   has to validate the schema and ownership of the contents.

With both `aya` and `btf`, `image.btf()?` reads the object's own type
layouts. Absent metadata yields `None`. Malformed, duplicated or incompatible
metadata returns an error. Use these layouts for event or map payloads
declared by the producer. Resolve kernel fields separately against vmlinux.
For example, `pulse` resolves a `Field<u64>` once from the C event definition
and calls `word.read(record.data())?` without an aligned cast or a copy of
the record. Keep the field only while that event ABI remains in use.

## Load and observe

This single-threaded observer needs only `rsl-ebpf` with the `aya` and
`btf` features. Pass the object compiled from [the synthetic pulse fixture](https://github.com/0typos/ttx/blob/0ad7d02273f5920be431a4b9257bb48924aec570/crates/rsl-ebpf/examples/pulse.bpf.c)
as the first argument in an isolated Linux guest. The tracepoint observes
the caller's own `getpid` and sends one constant word.

```rust
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{RingMap, take};
use rsl_ebpf::program::Hook;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read(std::env::args_os().nth(1).ok_or("missing object")?)?;
    let image = Image::parse(&bytes)?;
    let cookie = image.btf()?.ok_or("missing BTF")?
        .unique_struct("pulse_event")?.member("cookie")?.integer::<u64>()?;
    let id = std::process::id();
    let mut globals = Globals::default();
    globals.set("OWNER", id)?;
    globals.set("COOKIE", 42u64)?;
    let mut object = image.bind(&globals)?.load()?;
    let events: RingMap = take(&mut object, "PULSES")?;

    // SAFETY: This process is the only consumer of this new, unpinned ring.
    let mut reader = unsafe { events.reader()? };
    let hook = Hook::TracePoint { category: "syscalls", event: "sys_enter_getpid" };
    let link = hook.install(&mut object, "at_trace")?;
    assert_eq!(std::process::id(), id);
    drop(link);

    let record = reader.read()?.ok_or("missing event")?;
    assert_eq!(cookie.read(record.data())?, 42);
    record.consume();
    reader.publish();
    assert!(reader.read()?.is_none());
    println!("one typed event acknowledged");
    Ok(())
}
```

- `image.bind(&globals)?.load()?` loads the exact bytes validated by
  `bind`. The [prepared loader](src/image.rs) borrows the ELF and overrides.
  Drop the symbol index when it is no longer needed. Set target BTF, map
  capacities and pin paths before loading. A dispatcher can reuse one
  prepared loader with a different target table for each hook.
  Aya handles ELF relocation and submits programs to the kernel verifier.
  Keep a returned `Hook::install` link alive for as long as the attachment
  should last. Use `Hook::load` separately for staging.
- Use `take` to move a map out of the loaded object. A `ProgramTable` writes
  descriptors and reads back program IDs. `mapping::Array::from_map` checks
  the kernel ABI before mapping any part of an element. Its raw pointer
  still requires the application's access and synchronization protocol.
- `Observer::from_link` holds a program descriptor independently of its
  link. For a verified, detached `TracingProgram`, use
  `Observer::from(program)` to keep its counters across reattachment.
  Runtime and execution counts depend on kernel accounting.
  Unavailable skip counters stay unknown. A measured zero is distinct.
  Compare samples only while the program ID and installation are stable.
- Serialize all pin changes. Reconnect a missing tracing link only after
  checking the expected program or BTF target and the containing set's
  identity. Keep a conflicting pin intact.

## Read and recover

An unsafe `RingMap::reader` call requires exclusive consumer ownership
across all descriptors and pins. Keep the reader for the life of that map.
Readiness and cursor views do not consume events.

- Use `ring::wait([Some(events.as_fd()), stop], timeout)?` to wait on a
  ring and an optional stop descriptor. It returns one flag per slot.
  A disabled slot is always false. A signal returns `Interrupted` so
  the caller can check for shutdown. A hangup fails the whole wait.
  For a single nonblocking check, `ring::pending(&events)?` treats
  interruption as possible work.
- For a timer-driven ring, create `let wake = Wakeup::new(events.as_fd())?;`
  once. Wait on `wake.as_fd()` and call `wake.acknowledge()?` before
  draining. Unread records can then stay queued without waking every
  pass. Keep the timer for producers that suppress notifications.
- `reader.read()?` borrows a committed record. An empty or busy ring
  returns `None`. Discards advance only the local cursor.
- To process a fixed prefix, save `let end = reader.producer();` once.
  Use `reader.read_before(end)?` throughout the pass. Discards and adjacent
  reads stop at that position even if the producer has moved on. A busy
  reservation can still stop the pass early.
- `record.data()` borrows the payload, including across a ring wrap.
  `record.adjacent()?` stops at a discard or a busy reservation.
- `record.consume()` advances locally through the selected record.
  Commit any required application state, then call `reader.publish()`
  once for the completed prefix. Publish even after a discard-only pass.
- `reader.rewind()` replays the unpublished prefix. Dropping a reader
  never acknowledges it. Durable consumers must handle a crash between
  storing an event and publishing its position.
- `reader.consumer()` shares a read-only cursor with an independent
  observer without another mapping. It can outlive the reader and
  observes only published positions.

For live replacement, the caller serializes writers and implements
[`switch::Control`](src/switch.rs) over a five-word selector and two slots
per target. Install the inactive targets, seal their actual IDs in stable
order, then activate with one selector write. Recheck the old slot before
rolling back. Never reuse a generation ID for different code or layouts.

## Verification

The default tests exercise map contracts, global conflicts, ring framing
and interrupted generation changes. All-feature tests also build synthetic
ELF objects and map file-backed pages. Neither suite needs BPF privileges.

```bash
set -euo pipefail
cargo test --locked -p rsl-ebpf
cargo test --locked -p rsl-ebpf --all-features
cargo clippy --locked -p rsl-ebpf --all-targets --all-features -- -D warnings
```

The original implementation came from [ttx](https://github.com/0typos/ttx)
under the [MIT license](LICENSE-MIT). The application owns the hook set,
event schema, privacy policy, durable receipts and live guest tests.
