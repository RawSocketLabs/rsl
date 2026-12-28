# rsl-ebpf

Build a Rust BPF producer, inspect and link its ELF, attach it to Linux,
and test the whole observer in a disposable VM. The application, kernel
programs, test inputs and runner are in this repository. The loader calls
the Linux UAPI directly. It needs neither a separate loader nor a native
runtime library beyond libc.

- [Run the example](#run-the-example) to see a loss-checked latency report.
- [Build an application](#build-an-application) to embed a Rust producer.
- [Read and recover](#read-and-recover) for replay, backpressure and upgrades.
- [Verification](#verification) covers host tests, real kernels and your own test binary.
- [Supported objects, hooks and lifetimes](DESIGN.md) and [benchmark results](benches/README.md) give the limits and measured costs.

## Run the example

Run commands from the repository root on x86-64 Linux. Use a readable
kernel image with BPF, syscall tracepoints, perf events, ring buffers,
`BPF_F_CPU`, procfs, sysfs, tracefs and bpffs. The runner defaults to
`/usr/lib/modules/$(uname -r)/vmlinuz`. Pass `--kernel PATH` to select another.
It uses KVM when accessible and otherwise QEMU's software emulator.
No host BPF permissions, shared filesystem, network interface or virtual disk
are required. Use trusted kernels and application inputs.

Install `uv`, `rustup`, `qemu-system-x86_64` and LLVM's `llc` with the BPF
backend. The release host binaries use stable Rust and a static musl target.
Only the kernel crate uses nightly. The tested pair is rustc's LLVM 22.1.7
and system LLVM 23.1.8. Set `RSL_BPF_LLC` to a versioned executable if
necessary. For a fresh Rust installation, set up the build tools once.

```sh
rustup target add x86_64-unknown-linux-musl
rustup toolchain install nightly-2026-06-17 --profile minimal --component rust-src,clippy
llc --version
uv run --no-project python observability/ebpf/guest.py --observer-only
```

The runner builds a minimal initramfs and boots two virtual CPUs with
768 MiB of memory. Each run targets only the test thread's own `getpid`
calls. Expect both lines below with additional timing fields, followed by
`RSL_EBPF_PASS` and a successful exit. Timings vary.

```text
calls=10000 paired=0 submitted=20000 dropped=0 ...
calls=10000 paired=1 submitted=10000 dropped=0 ...
```

The [first producer](examples/latency/kernel/src/main.rs) sends a timestamp
and phase at each edge. The [second](examples/latency/kernel/src/bin/paired.rs)
stores an entry timestamp by thread identity, removes it on exit and sends
one duration. The [host](examples/latency/main.rs) patches `OWNER`, opens
a new ring, installs both hooks, generates calls in batches of at most 256,
drains a fixed prefix and detaches. Its [report](examples/latency/report.rs)
rejects loss, missing pairs, malformed events and unexpected counts before
calculating exact nearest-rank percentiles. It also checks for a leftover
kernel timestamp. `p50_ns` and `p99_ns` describe the interval between hooks.
`loop_ns` includes generation, polling, decoding and acknowledgment.

## Choose features

`rsl-ebpf` 0.2 and the [`rsl` facade](../../rsl/README.md) 0.3 are unpublished.
Use the direct dependency with default features disabled in the kernel
crate. The facade's `full` bundle includes portable eBPF with BTF only.

| Direct feature | Facade feature | Capability |
|---|---|---|
| Default | `ebpf` also enables `btf` | Portable maps, counters, ring framing and generation changes. On BPF, `core`-only declarations and helpers. |
| `btf` | `ebpf` | Borrowed BTF layouts and groups of checked bindings |
| `build` | `ebpf-build` | Standard-library helper for a host Cargo build script |
| `elf` | `ebpf-elf` | Offline inspection and linking, including `btf` |
| `linux` | `ebpf-linux` | Mapping, readiness and the in-memory test ring |
| `loader` | `ebpf-loader` | `elf` and `linux` plus native maps, verification, attachments, pin recovery and telemetry |

For a 0.1 application, replace the previous loader feature with `loader`
(or `ebpf-loader` on the facade). Remove imports of external loader
types. Use `loader::Object`, `program::ProgramFd` and `program::Link`.
Map configuration now returns `Result`. Pass the parsed kernel BTF to
the relevant `Hook`. For a reader using an existing ring, `linux` is enough.

## Build an application

Start with the [detached kernel package](examples/latency/kernel/Cargo.toml).
Keep its own `[workspace]`, release profile and lockfile so host features
cannot pull `std` into the BPF target. Declare exported maps with
[`producer`](src/producer.rs). Initialize every byte of the event, check
`Ring::output` and count failures independently. A zero `OWNER` leaves these
examples disabled. This filter assumes the host application runs in the
initial PID namespace.

For an external project, use the same reviewed Git revision in both
packages. In the kernel package use the dependency below without features.
In the host package, enable the loader at runtime and the build helper
only for the build script.

```toml
[dependencies]
rsl-ebpf = { git = "https://github.com/RawSocketLabs/rsl.git", rev = "<commit>", features = ["loader"] }

[build-dependencies]
rsl-ebpf = { git = "https://github.com/RawSocketLabs/rsl.git", rev = "<commit>", features = ["build"] }
```

With sibling `host` and `kernel` directories, put this in the host's `build.rs`.
The binary name must match a target in the kernel package. Declare shared
inputs outside the kernel package with additional Cargo rerun directives.

```rust
fn main() -> std::io::Result<()> {
    rsl_ebpf::build::kernel("../kernel", "rsl-latency-kernel", "nightly-2026-06-17")?;
    Ok(())
}
```

[`build::kernel`](src/build.rs) chooses the BPF target from the host
application's target byte order. It uses a separate Cargo target directory,
compiles a locked binary with whole-program LTO and passes one bitcode
module to `llc`. The new ELF replaces the previous output only after both
commands succeed and the header matches the requested BPF target.
In the [host example](examples/latency/main.rs), replace the file read with
`let bytes = include_bytes!(concat!(env!("OUT_DIR"), "/rsl-latency-kernel"));`
and pass `bytes` directly to `Image::parse`. The host example also uses
`libc` for explicit syscalls. Its separate-file form lets the same observer
exercise both producers without recompilation.

### Compile without a host crate

[The compiler example](examples/compile.rs) calls `build::compile` directly.
Use this to prepare an object on a build machine without QEMU or a musl
target. Change `little` to `big` for a big-endian observer. The object and
the reusable compilation cache go into the output directory.

```sh
cargo run --locked -p rsl-ebpf --features build --example compile -- \
  observability/ebpf/examples/latency/kernel paired nightly-2026-06-17 little target/observer
cargo run --locked -p rsl-ebpf --features elf --example inspect -- --link target/observer/paired
```

### Inspect and bind offline

```sh
uv run --no-project python observability/ebpf/guest.py --build-only
# Set OBJECT to the printed latency.o path.
cargo run --locked -p rsl-ebpf --features elf --example inspect -- --link "$OBJECT"
```

Omit `--link` to inventory either byte order. Linking requires matching
endianness. The inspector shows symbol names, sizes and locations, never
the values of overrides. A successful link still needs kernel verification.

1. Use `image.btf()?` for the producer's payload types. For kernel fields,
   parse the target kernel's BTF separately and choose its pointer width.
   Resolve `let tty = btf.unique_struct("tty_struct")?;` once and then
   `tty.member("index")?.integer::<i32>()?`. See the
   [codec guide](../../codecs/btf/README.md) for bitfields and ambiguities.
2. [`Resolver::checked`](src/layout.rs) validates a group of fields against
   one index. Merge successful groups with [`Globals::extend`](src/globals.rs).
   Conflicting widths or values leave the previous plan intact.
3. `Image::parse(bytes)?.bind(&globals)?` checks scalar overrides and
   links each entry with its reachable functions. Inspect `plan.inventory()`
   against the application's expected schema. Set capacities and any
   explicit pin paths before `plan.load()?`.
4. `load` instantiates maps. `Hook::load` verifies a program for staging,
   `Hook::attach` attaches a verified program, and `Hook::install` combines
   the two. Keep the returned link alive. [The design guide](DESIGN.md)
   describes persistence and failure boundaries, including how to handle
   an attachment failure after creating pins.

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

Run the host tests without loading a BPF program. The default suite checks
contracts and interrupted generation changes. Additional features cover
ELF fixtures, type metadata, mappings, replay and the observer's report.

```sh
cargo test --locked -p btf
cargo test --locked -p rsl-ebpf
cargo test --locked -p rsl-ebpf --all-features
cargo clippy --locked -p rsl-ebpf --all-targets --all-features -- -D warnings
uv run --no-project python -m unittest discover -s observability/ebpf -p test_guest.py
uv run --no-project python observability/ebpf/guest.py --check
```

[`testing::ring`](src/testing.rs) pairs a single writer with the production
reader over a sealed memory file. Exercise application sinks with submitted,
busy, discarded and wrapped records. [These tests](tests/replay.rs) show
unpublished replay and backpressure. The fixture models neither kernel
wakeup policy nor competing producers.

### Linux integration tests

Add Clang with the BPF backend for [the small C fixture](examples/guest/contracts.bpf.c).
It exercises BTF-defined maps and both ELF byte orders independently of
the Rust toolchain. The two Rust observers run first. The
[guest assertions](examples/guest/contracts.rs) cover all seven hook families,
real ring loss and replay, pin compatibility and recovery, verifier rejection,
map access and dispatch through a program array.

```sh
uv run --no-project python observability/ebpf/guest.py
uv run --no-project python observability/ebpf/guest.py --kernel "$KERNEL_A" --kernel "$KERNEL_B"
uv run --no-project python observability/ebpf/guest.py --observer-only --accel tcg --timeout 180
```

The full suite also needs kernel BTF, kprobe PMU support and BPF trampolines.
Use `--test` to run your own trusted static x86-64 Linux test as root in the
same guest. It replaces the bundled suite. With `--object` it receives
`/test.o` as its sole argument. Without it the binary may embed its own
program. This mode only builds the stable guest init, so prebuilt tests
can run without the BPF build toolchain or LLVM.

```sh
uv run --no-project python observability/ebpf/guest.py --test "$STATIC_TEST" --object "$OBJECT"
```

A failed test, timeout, missing completion marker or QEMU error fails the
runner. It prints the guest log, including verifier errors. See
[benchmarks](benches/README.md) for performance runs and interpretation.

The original portable implementation came from
[ttx](https://github.com/0typos/ttx) under the [MIT license](LICENSE-MIT).
Applications own their event schemas, collection policy and durable storage.
