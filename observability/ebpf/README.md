# rsl-ebpf

Build a Rust BPF producer, inspect and link its ELF, attach it to Linux,
and test the whole observer in a disposable VM. The application, kernel
programs, test inputs and runner are in this repository. The loader calls
the Linux UAPI directly. It needs neither a separate loader nor a native
runtime library beyond libc.

**New to eBPF?** [Follow the guide](guide/README.md) or look up a term in
the [glossary](guide/terms.md). On Linux with stable Rust you can try
the production reader immediately, without root, nightly Rust or a VM.

```sh
cargo run --locked -p rsl-ebpf --features linux --example replay
```

The example prints `received 125 ns, replayed 125 ns`. Continue with
[a standalone Cargo application](guide/first-program.md) or
[the same syscall observed seven ways](guide/hooks.md). To trace a
function you own, try [application probes and USDT](guide/userspace.md).
To find where a CPU-bound thread spends time, try
[perf sampling and stack attribution](guide/profiling.md).
To observe a UDP datagram through the network stack, try the
[packet hook walkthrough](guide/packets.md).

**Porting an observer?** Check [toolkit coverage](guide/coverage.md) and
[inspect an object offline](guide/objects.md) before choosing a loader.

- [Run the example](#run-the-example) to see a loss-checked latency report.
- [Watch programs start](guide/bindings.md#read-the-event) to read the arguments of a system call.
- [Build an application](#build-an-application) to embed a Rust producer.
- [Read and recover](#read-and-recover) for replay, backpressure and upgrades.
- [Verification](#verification) covers host tests, real kernels and your own test binary.
- [Supported objects, hooks and lifetimes](DESIGN.md) and [benchmark results](benches/README.md) give the limits and measured costs.

## Run the example

Run commands from the repository root on x86-64 Linux. Use a readable
kernel image with BPF, syscall tracepoints, perf events, ring buffers,
procfs, sysfs, tracefs and bpffs. The runner defaults to
`/usr/lib/modules/$(uname -r)/vmlinuz`. Pass `--kernel PATH` to select another.
It uses KVM when accessible and otherwise QEMU's software emulator.
No host BPF permissions, shared filesystem, network adapter or virtual disk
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

`rsl-ebpf` 0.3 and the [`rsl` facade](../../rsl/README.md) 0.4 are unpublished.
Use the direct dependency with default features disabled in the kernel
crate. The facade's `full` bundle includes portable eBPF with BTF only.

| Direct feature | Facade feature | Capability |
|---|---|---|
| None on a BPF target | Use the direct crate | `core`-only declarations and [BPF helpers](src/producer.rs) |
| None on the host | `ebpf` adds `btf` | Portable maps, stack decoding, counters, ring framing, global bindings and generation changes |
| `btf` | `ebpf` | Borrowed BTF layouts and groups of checked bindings |
| `build` | `ebpf-build` | Standard-library helper for a host Cargo build script |
| `bindings` | `ebpf-bindings` | [Generate Rust source](guide/bindings.md) for ELF names and selected BTF fields. Includes `elf` |
| `elf` | `ebpf-elf` | Offline inspection and linking, including `btf`, [CO-RE relocation](guide/objects.md#apply-co-re-to-an-existing-object) and executable symbol and USDT resolution |
| `linux` | `ebpf-linux` | Mapping, readiness and the in-memory test ring |
| `loader` | `ebpf-loader` | `elf` and `linux` plus native maps, verification, attachments, pin recovery and telemetry |

Cargo features are additive. The direct crate's default set is empty.
Every eBPF facade feature includes `ebpf` and therefore BTF. `ebpf-loader`
activates `ebpf-elf` and `ebpf-linux`. Neither loader includes the compiler.
Use `build` or `ebpf-build` in build dependencies when you compile a
producer in `build.rs`. A host consuming a prebuilt ELF can omit it.
Add `bindings` to the build dependency to emit a checked `Observer`. The
generated code itself needs only `loader` for object handles or `btf`
for field selectors. The producer attributes need no features.
The `linux` and `loader` paths require Linux. The portable contracts and
`btf` can run on a `no_std` host with `alloc`.

Select a hook with [`program::Hook`](guide/hooks.md) or a
[`program::UdpFilter`](guide/packets.md) at runtime. Cargo
does not choose the event. Map creation and lookup flags are Linux ABI
values. For instance, [`BPF_F_CPU`](https://github.com/torvalds/linux/blob/v7.3/include/uapi/linux/bpf.h#L1375)
selects one CPU's value on a per-CPU lookup. The [counter reader](guide/maps.md#read-a-counter)
also works on older kernels such as Linux 6.19 using a packed lookup.
For permission errors and missing events, check the running kernel's
access policy and tracefs.

For a 0.2 application, add a fallback arm to matches on `ProgramSection`,
`Hook`, `ProgramError`, `maps::Mismatch`, `ring::Fault`, `image::Error` and
`loader::Error`. These enums are now non-exhaustive. Reject unrecognized
entries in a closed object contract. `inventory.programs[name]` now returns an
`image::Entry`, whose `.section` gives the `ProgramSection`. `loader::TakeError`
now owns its map name instead of borrowing it (`TakeError` rather than
`TakeError<'a>`). These hooks changed.

| Before | Now |
|---|---|
| `Hook::FEntry(name, &btf)`, `Hook::FExit(name, &btf)` | `Hook::Function(name, &btf)`. The section says which of the two it is. |
| `Hook::KRetProbe(name)` | `Hook::KProbe(name)`. The section says whether it is an entry or return probe; `Hook::KProbe` on a `kretprobe` program now attaches the return probe instead of returning an error. |
| `Hook::URetProbe(probe)` | `Hook::UProbe(probe)`. The section says whether it is an entry or return probe. |
| `Hook::TcxIngress(index)`, `Hook::TcxEgress(index)` | `Hook::Tcx(index)`. The section says the direction. |
| `Hook::CgroupIngress(group)`, `Hook::CgroupEgress(group)` | `Hook::Cgroup(group)`. The section says the direction. |

The host's `HashMap` and `Array` now take types instead of widths.

| Before | Now |
|---|---|
| `HashMap<4, 8>`, `Array<8>` | `HashMap<[u8; 4], [u8; 8]>`, `Array<[u8; 8]>`, or your own types such as `HashMap<u32, u64>` |
| `map.update(&key.to_ne_bytes(), …)` | `map.update(&key, …)` with `HashMap<u32, u64>` |

Generated bindings used to return `MapData` for most other kinds of map. They
now return a typed handle such as `Queue`, `PerCpuHashMap` or `Descriptors`.
Its `map()` method gives the `MapData`.

In a 0.2 producer, state the key, value and event types: `HashMap<8, 8>`
becomes `HashMap<u64, u64>` and `Ring` becomes `Ring<T>`. Call `send` with a
`T` instead of `output` with bytes. Replace hand-written sections with the
[attributes](guide/bindings.md#write-the-producer). The map layouts and symbol
names are unchanged for the host.

A producer that already uses attributes with strings writes bare names now.
Only a name that Rust cannot spell keeps its quotes.

| Before | Now |
|---|---|
| `#[fentry("tcp_v4_connect")]` | `#[fentry(tcp_v4_connect)]` |
| `#[tracepoint("sched/sched_switch")]` | `#[tracepoint(sched::sched_switch)]` |
| `#[tracepoint("syscalls/sys_enter_execve")]` | `#[syscall_enter(execve)]` |
| `#[tracepoint("syscalls/sys_enter_newstat")]` | `#[syscall_enter(stat)]` |
| `#[kprobe("vfs_read.cold")]` | Unchanged |

Read an argument as [a parameter](guide/bindings.md#read-the-event) instead of
through `ctx.as_ptr()` or `ctx.arg(i)`. Both still work.

`stat` is not a typo in the fourth row. Linux gives the modern call that name
only in its table, and `sys_enter_stat` belongs to an obsolete one.

For a 0.1 application, replace the previous loader feature with `loader`
(or `ebpf-loader` on the facade). Remove imports of external loader
types. Use `loader::Object`, `program::ProgramFd` and `program::Link`.
Map configuration now returns `Result`. Pass the parsed kernel BTF to
the relevant `Hook`. For a reader using an existing ring, `linux` is enough.

## Build an application

For a working host, build script and kernel package, use
[`new.py`](guide/first-program.md). The starter uses [typed declarations
and generated host bindings](guide/bindings.md). To integrate with an existing project,
start with the [detached kernel package](examples/latency/kernel/Cargo.toml).
Keep its own `[workspace]`, release profile and lockfile so host features
cannot pull `std` into the BPF target. Declare exported maps with
[`producer`](src/producer.rs). Check the result of `Ring::send` and count
failures independently. A zero `OWNER` leaves these
examples disabled. This filter assumes the host application runs in the
initial PID namespace.

For an external project, use the same reviewed Git revision in both
packages. In the kernel package use `default-features = false` and omit
the `features` key.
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
compiles a locked binary with whole-program LTO and passes one
LLVM module to `llc`. The new ELF replaces the previous output only after both
commands succeed and the header matches the requested BPF target.
In the [host example](examples/latency/main.rs), replace the file read with
`let bytes = include_bytes!(concat!(env!("OUT_DIR"), "/rsl-latency-kernel"));`
and pass `bytes` directly to `Image::parse`. The host example also uses
`libc` for explicit syscalls. Its separate-file form lets the same observer
exercise both producers without recompilation.

`build::kernel_for` does the same for an instruction set of your choice.
[Newer instructions](guide/first-program.md#use-newer-instructions) need a
newer kernel.

### Compile without a host crate

[The compiler example](examples/compile.rs) calls `build::compile` directly.
Use this to prepare an object on a build machine without QEMU or a musl
target. Change `little` to `big` for a big-endian observer, and add `v4` at
the end for the newest instructions. The object and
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

- For one record type and no replay, [`loader::Events`](guide/bindings.md#read-events-as-values)
  wraps all of this without unsafe code. It exists for unpinned rings.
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

The Rust blocks in the [walkthrough](guide/README.md) run as doctests
under the corresponding host features. To check a single boundary, run
`cargo test --locked -p rsl-ebpf --no-default-features --features elf`
or `cargo test --locked -p rsl --test namespaces --features ebpf-elf`.
Cargo merges features within a build, so check the minimal feature by itself.
For the two API references, use the regular host toolchain and the BPF
toolchain respectively.

```sh
cargo doc --locked -p rsl-ebpf --no-deps --all-features --open
cargo +nightly-2026-06-17 doc --locked -p rsl-ebpf --no-deps \
  --no-default-features -Z build-std=core --target bpfel-unknown-none --open
```

With dependencies cached, check the exact features Cargo resolves for
the crate, the facade and its `full` bundle. Each selection runs in its
own Cargo invocation. This checks the dependency graph without compiling.

```sh
uv run --no-project python observability/ebpf/test_starter.py FeatureSets
```

After [setting up the compilers](guide/first-program.md#set-up-the-two-compilers)
omit `FeatureSets` to compile two fresh applications offline. The first
lints and links the starter. The second renames the crate, compiles
each program family, verifies a moved BTF field and checks that invalid
host calls fail at compile time.

[`testing::ring`](src/testing.rs) pairs a single writer with the production
reader over a sealed memory file. Exercise application sinks with submitted,
busy, discarded and wrapped records. [These tests](tests/replay.rs) show
unpublished replay and backpressure. The fixture models neither kernel
wakeup policy nor competing producers.

### Linux integration tests

To try seven kernel tracing families with just Rust producers, run
`uv run --no-project python observability/ebpf/guest.py --hooks`.
The [hook guide](guide/hooks.md) explains the guest prerequisites, the
expected counts and the input layout for each family.

Use `uv run --no-project python observability/ebpf/guest.py --userspace`
for a Rust provider with an entry, a return and two static markers.
This [test](examples/guest/userspace.rs) also checks that a partial
installation rolls back, including its reference counter.

Run `uv run --no-project python observability/ebpf/guest.py --profile`
to sample a known hot function at a fixed period and at a target frequency.
The [profiling guide](guide/profiling.md) explains the two stack formats,
per-sample weights, symbol lookup and the deliberate failure pass.

With `--branches` instead, a second example shows
[which branches the processor recorded](guide/profiling.md#look-at-the-branches-before-a-sample)
before each sample. Few virtual machines have them, and the example then says so.

Run `uv run --no-project python observability/ebpf/guest.py --packets`
to [test synthetic frames and live packet delivery](guide/packets.md).
The runner uses only loopback inside the VM. It checks UDP socket filters,
generic XDP, TCX chaining and cgroup v2 ingress and egress. Use
[`--packet-bench`](benches/README.md#loopback-datagrams) for paired measurements.

Five more options prove the remaining hooks and the kernel's helpers, each with a Rust producer
and a host half beside it.

| Option | Covers |
|---|---|
| `--functions` | Function, multi-function and session probes, security hooks, iterators, modules, programs observing programs, infrared ([host](examples/guest/functions.rs), [kernel](examples/latency/kernel/src/bin/functions.rs)) |
| `--groups` | Every cgroup hook, with order, revision, update and detach ([host](examples/guest/groups.rs), [kernel](examples/latency/kernel/src/bin/groups.rs)) |
| `--helpers` | The safe functions over kernel helpers, on real packets, sockets and threads ([host](examples/guest/helpers.rs), [kernel](examples/latency/kernel/src/bin/helpers.rs)) |
| `--maps` | Every kind of map, filled by one side and read by the other, with live forwarding between interfaces, CPUs and sockets ([host](examples/guest/maps.rs), [kernel](examples/latency/kernel/src/bin/maps.rs)) |
| `--network` | Socket maps, socket lookup, `SO_REUSEPORT`, flow dissector, netfilter, TCX order, netkit, routes and XDP buffers ([host](examples/guest/network.rs), [kernel](examples/latency/kernel/src/bin/network.rs)) |
| `--walks` | Iterators over maps, programs, links, map elements, sockets, cgroups, memory, routes and more, loading with few permissions, and a packet into another network namespace ([host](examples/guest/walks.rs), [kernel](examples/latency/kernel/src/bin/walks.rs)) |
| `--watches` | Programs that run when an address is read, written, executed or missing in memory ([host](examples/guest/watches.rs), [kernel](examples/latency/kernel/src/bin/watches.rs)) |

They need kernel modules for a virtual infrared receiver, a virtual
network pair and netfilter defragmentation. With the installed kernel the
runner finds these itself. For another kernel name each file with `--module`,
dependencies first.

Add Clang with the BPF backend for [the small C fixture](examples/guest/contracts.bpf.c).
`--replace` needs it too. It exercises BTF-defined maps and both ELF byte orders independently of
the Rust toolchain. The
[guest assertions](examples/guest/contracts.rs) cover seven tracing hooks,
real ring loss and replay, pin compatibility and recovery, verifier rejection,
map access and dispatch through a program array. `--clang` runs a
[second C object](examples/guest/clang.bpf.c) with an arena, jump tables and
kernel functions that may be missing. It is part of the full suite, and was
compiled with Clang 23.1: older versions may lack the `goto *` in it. With
`--gcc bpf-unknown-none-gcc` GCC compiles the other fixtures.

```sh
uv run --no-project python observability/ebpf/guest.py
uv run --no-project python observability/ebpf/guest.py --kernel "$KERNEL_A" --kernel "$KERNEL_B"
uv run --no-project python observability/ebpf/guest.py --observer-only --accel tcg --timeout 180
```

To test an arm64 kernel in an emulator, install `qemu-system-aarch64` and the
Rust target `aarch64-unknown-linux-musl`. Name a folder with that kernel's
`vmlinuz` and modules, as a distribution's packages have it.

```sh
uv run --no-project python observability/ebpf/guest.py --machine aarch64 --modules "$FOLDER" --timeout 600
```

`riscv64`, `s390x`, `powerpc64le`, `loongarch64`, `arm`, `mips64el` and
`powerpc` work the same way. Build a kernel with BTF for the last three, as in
[Small processors](guide/coverage.md#small-processors). Rust has
no ready static libraries for all of them, so the runner builds the standard
library with the pinned nightly toolchain and links with
[Zig](https://ziglang.org), which has to be on `PATH` as `zig`. It also uses
`zstd` to unpack some kernels and modules, `qemu-s390x` to sign programs in the
byte order of s390x, and the UEFI firmware that QEMU's package for LoongArch
brings along.

The full suite also needs kernel BTF, kprobe and uprobe PMUs, USDT reference
counters, attachment cookies, perf software clocks, user stack walking,
stack trace maps, BPF trampolines, Linux 7.3 and the
[packet test prerequisites](guide/packets.md#run-the-example). The host needs
`openssl` to sign programs. QEMU must have the network cards `igb`, `vmxnet3`,
`virtio-net-pci` and `e1000e`, which no host network reaches. `--drivers` runs
only their test.

Two optional tests have extra prerequisites. [`--pmu`](guide/profiling.md#try-hardware-counters)
samples cycles and retired instructions on a virtualized hardware PMU.
[`--xdp-driver`](guide/packets.md#check-driver-mode) exercises native XDP
on an isolated TAP device inside the guest. Both fail if the requested
facility is unavailable. Neither runs by default.

`--offload` needs the kernel module `netdevsim`, a simulated network card.
Fedora has it in `kernel-modules-internal`. Without the module, the full suite
leaves this test out and says so.

Use `--test` to run your own trusted static Linux test as root in the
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
