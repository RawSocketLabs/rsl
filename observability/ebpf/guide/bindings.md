# 8. Generate typed bindings

Rename the counter in [your first observer](first-program.md) from
`CALLS` to `REQUESTS`. Fix both uses in the producer and run `cargo check`
in the host. Rust points to `take_calls`. Change it to `take_requests`.
The host now compiles against the new object. That feedback loop is
the main reason to generate bindings.

## What the build produces

The starter has three inputs to Cargo. The kernel package depends on
`rsl-ebpf` with no features. The host uses `loader`. Its **build dependency**
uses `build` and `bindings`. These are independent because the producer,
build script and host can run on three different architectures.

The [starter's build script](../starter/build.rs) compiles `count` and
writes `count.rs` beside it. The [host](../starter/main.rs) includes the
file in `pub mod observer`. Keep each object in its own module. Rebuild
from the producer when a declaration changes. Leave Cargo's output alone.

| Producer declaration | Host call | Rust checks |
|---|---|---|
| `global!(static OWNER: ThreadFilter = ThreadFilter::disabled())` | `observer::globals::set_owner(&mut globals, key)?` | The key has type `u64`. Passing a `u32` fails to compile. |
| `map!(static CALLS: Counters = Counters::new(1))` | `observer::maps::take_calls(&mut app)?` | The returned handle has type `PerCpuCounters`. |
| `program!(tracepoint fn count(_event) { … })` | `observer::programs::install_count(&mut app, "syscalls", "sys_enter_getpid")?` | This family takes a category and an event. A function probe takes a site or symbol instead. |

The module also exports `OBJECT`, the matching bytes. Call `Image::parse`
and `bind` or [`bind_for`](objects.md#apply-co-re-to-an-existing-object)
before loading. Those steps remain explicit so you can inspect the
plan, adjust capacity and configure reuse. Keep the returned link alive
throughout observation. A USDT group returns one link per site. A
socket filter returns a fresh bound UDP socket that owns the attachment.

**Where checks happen.** The compiler catches stale names, wrong argument
types and attempts to use a method from another context. The generator
cannot tell whether a `u64` represents nanoseconds or a thread key.
`bind` validates global widths and overlapping exports. A generated map
accessor checks the live kind, widths and flags, allowing a capacity
override. A failed check leaves the handle available. Linux verifies
each program and decides whether the selected target can be attached.

## Write the producer

Use the [counter](../examples/latency/kernel/src/bin/count.rs) for a
complete kernel package. The four macros emit ordinary exported symbols
and sections. They need no procedural macro crate or separate linker.

```text
rsl_ebpf::license!("GPL");
rsl_ebpf::map!(static CALLS: Counters = Counters::new(1));
rsl_ebpf::global!(static OWNER: ThreadFilter = ThreadFilter::disabled());

rsl_ebpf::program!(tracepoint fn count(_event) {
    if OWNER.is_current() {
        let _ = CALLS.increment(0);
    }
    0
});
```

Declare the applicable license once per object. Each entry takes a single
invocation-scoped `Context` and returns a `u32`. `program!` selects the
section and the context marker together. Targets such as the tracepoint
event name stay in the host. A marker identifies the family only. To
read a raw record or register through `as_ptr()` you must still establish
the target layout, alignment, architecture and argument ABI.

| Family token | Try this |
|---|---|
| `tracepoint`, `raw_tp`, `tp_btf` | Compare [three representations of one event](hooks.md). |
| `kprobe`, `kretprobe`, `fentry`, `fexit` | Compare [function entry and return](hooks.md). The unwrapped declarations in [the tour](../examples/latency/kernel/src/bin/hooks.rs) show the underlying ABI. |
| `uprobe`, `uretprobe`, `usdt` | [Check the thread first](userspace.md), then read `ctx.cookie()` for USDT sites. |
| `perf_event` | [Capture a stack](profiling.md) with `ctx.stack_id(&STACKS, Space::User, 0)`. Preserve a negative helper result separately from the ID. |
| `socket`, `xdp`, `tcx_ingress`, `tcx_egress`, `cgroup_ingress`, `cgroup_egress` | [Observe delivery](packets.md). Use `ctx.pass()` to select the appropriate continuation for each family. |

`map!` accepts the toolkit's `Counters`, `HashMap<K, V>`, `Ring` and
`StackTrace<DEPTH>`. `global!` accepts `u32`, `u64` and `ThreadFilter`.
Every bit pattern must be valid after a host override. For integer
words use a volatile read in the producer so an optimizer cannot
substitute the initial value. `ThreadFilter::is_current` already does this.

## Start with a prebuilt object

`Generator::object` returns source as a string. It does not run Cargo,
inspect the local kernel or embed the bytes. This works for compatible
objects from other compilers too. The caller can add its own embedding
policy and track the input file in its build system.

```rust
use rsl_ebpf::{bindings::Generator, image::Image};

fn accessors(bytes: &[u8]) -> Result<String, Box<dyn std::error::Error>> {
    let image = Image::parse(bytes)?;
    let generator = Generator::new("rsl::ebpf")?;
    Ok(generator.object(&image)?)
}
```

Use `Generator::default()` for `rsl_ebpf`. The example selects the
`rsl` facade with `ebpf-bindings` at build time and `ebpf-loader` at
runtime. If Cargo renames your runtime dependency to `kit`, pass `"kit"`.
Do not include a leading `::`. An invalid path is rejected.

- Only unique exported four- and eight-byte read-only values get
  setters. The arguments carry unsigned bits of the declared width.
  For hand-written exports, ensure the producer accepts the chosen
  bits. ELF symbol sizes cannot express a Rust validity invariant.
- Explicit object maps get accessors. Arrays and ordinary or LRU hashes
  use fixed-size byte arrays for values and hash keys up to 4,096 bytes.
  The generator also recognizes program tables, 64-bit per-CPU counters,
  rings and stack traces. Other layouts get a checked `MapData` handle.
  That handle supports byte operations only for [certain kinds](../DESIGN.md).
- Names become lowercase ASCII suffixes. Punctuation separates words,
  so `A-B` and `a_b` would both produce `take_a_b`. The generator rejects
  that collision within one namespace. Each name may use at most 255
  bytes. Generated source is limited to 8 MiB.

## Resolve BTF fields on each target

Suppose a record uses the kernel's `task_struct` layout. During the
build, select just two fields from a reference BTF file. This avoids
copying an entire C definition with build-machine offsets into the host.

```rust
use rsl_ebpf::{bindings::Generator, btf::Btf};

fn selectors(reference: &[u8]) -> Result<String, Box<dyn std::error::Error>> {
    let btf = Btf::parse(reference)?;
    Ok(Generator::default().fields(&btf, "task_struct", &["pid", "tgid"])?)
}
```

Write the returned source to `OUT_DIR/task.rs`. The consumer needs only
the `btf` feature. It includes the file and resolves the two positions
once from the BTF describing the actual sample.

```text
mod task { include!(concat!(env!("OUT_DIR"), "/task.rs")); }
let fields = task::Fields::resolve(&target_btf)?;
let pid: i32 = fields.field_pid.read(sample)?;
let process: i32 = fields.field_tgid.read(sample)?;
```

If the target moves `pid`, the new offset is used. If it changes sign,
width or representation, resolution fails. Short samples fail on read.
Use this with a byte sample you already own. BTF describes a layout and
provides no access to kernel memory.

Select up to 256 whole integer or enum fields, including dotted embedded
members such as `header.kind`. The depth limit is 16. Pointers, arrays,
bitfields and entire nested structs require explicit [BTF APIs](../../../codecs/btf/README.md)
or an appropriate [CO-RE operation](objects.md#apply-co-re-to-an-existing-object).

## Test the interface without privileges

Run the generator fixtures first. With the [producer toolchain](first-program.md#set-up-the-two-compilers)
and cached dependencies, compile the separate consumer tests as well.

```sh
cargo test --locked -p rsl-ebpf --features bindings,build --test bindings
uv run --no-project python observability/ebpf/test_starter.py
```

The [external test](../test_starter.py) builds and links the starter,
renames a dependency, compiles every family, moves a field between
synthetic layouts and checks five expected Rust compilation failures.
These include an unguarded pointer read and a global whose type excludes
zero. See the [build-time measurements](../benches/README.md#generating-rust-bindings).
For verification and actual attachment, run the [live counter](first-program.md#run-the-live-test).

[Previous · Profile a CPU workload](profiling.md) · [Next · Follow a datagram](packets.md) · [Glossary](terms.md)
