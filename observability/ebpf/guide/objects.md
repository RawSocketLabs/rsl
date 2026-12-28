# 5. Inspect and port an object

An ELF that links successfully can still fail verification. A verified
program can still target the wrong event. Check each boundary separately
so that a failed run tells you what to fix.

## Inspect without loading

With [nightly and LLVM installed](first-program.md#set-up-the-two-compilers),
compile just the counter. This path requires neither a VM nor a BPF-capable
host kernel. Use a little-endian host for the linking step below.

```sh
cargo run --locked -p rsl-ebpf --features build --example compile -- \
  observability/ebpf/examples/latency/kernel count nightly-2026-06-17 little target/observer
cargo run --locked -p rsl-ebpf --features elf --example inspect -- --link target/observer/count
```

Find the program `count`, the explicit map `CALLS` and the eight-byte
override `OWNER`. The inventory also contains internal maps backing
global sections. Changing the compiler can change their names and the
instruction count. Compile with `big` to inspect a big-endian object.
Omit `--link` for an object whose byte order differs from the host.

Here is the offline check in a caller. The application specifies its
required symbols, section and counter geometry. With the `elf` feature,
the returned plan contains no open BPF descriptors.

```rust
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Image, Prepared, ProgramSection};

fn prepare(bytes: &[u8], owner: u64) -> Result<Prepared<'_>, Box<dyn std::error::Error>> {
    let mut values = Globals::default();
    values.set("OWNER", owner)?;
    let plan = Image::parse(bytes)?.bind(&values)?;
    let inventory = plan.inventory();
    if inventory.programs.get("count") != Some(&ProgramSection::TracePoint) {
        return Err("missing count tracepoint".into());
    }
    let calls = inventory.maps.get("CALLS").ok_or("missing CALLS")?;
    let layout = calls.layout;
    if (layout.key_size, layout.value_size, layout.max_entries) != (4, 8, 1) {
        return Err("unexpected counter geometry".into());
    }
    Ok(plan)
}
```

A symbol's width is part of the contract. Binding `OWNER` with a `u32`
fails even when the numeric value fits. Keep the ELF bytes alive while
using the plan. Decide explicitly whether to allow extra entries. Inspect
map kind, access flags, capacities and pin requests as well as widths
before using externally supplied artifacts. Load only trusted objects.

## Separate two sources of type information

| Input | What the types describe | First operation |
|---|---|---|
| Object `.BTF` | The compiled program's maps, declarations and payload types | `Image::btf()`, which returns `None` when absent |
| Target kernel BTF | The running kernel's structures, functions and tracepoint typedefs | `Btf::parse` on the target's `/sys/kernel/btf/vmlinux` bytes |

A numeric type ID belongs to its own BTF source. Parse the target once
and cache resolved fields for that target. A concrete example using the
`btf` feature reads a **caller-supplied** structure sample.

```rust
use rsl_ebpf::btf::{Btf, Error, Field};

fn pid_field(bytes: &[u8]) -> Result<Field<i32>, Error> {
    let btf = Btf::parse(bytes)?;
    let task = btf.unique_struct("task_struct")?;
    task.member("pid")?.integer::<i32>()
}

fn decode_pid(pid: Field<i32>, sample: &[u8]) -> Result<i32, Error> {
    pid.read(sample)
}
```

This example reads bytes already provided by the caller. Choose the
target pointer width explicitly before resolving pointer fields. Use
[the codec guide](../../../codecs/btf/README.md) for ambiguity, arrays,
bitfields and nested members.

## Handle portability deliberately

Suppose your producer exports `OFF_PID` and expects a whole, byte-aligned
32-bit integer at that offset. Resolve the member, check its type and
offset, and add the result to your bindings. A bitfield needs additional
information, so do not turn a bitfield into an ordinary offset.

```rust
use rsl_ebpf::{btf::Btf, globals::Globals};

fn offsets(kernel: &Btf<'_>) -> Result<Globals<'static>, Box<dyn std::error::Error>> {
    let task = kernel.unique_struct("task_struct")?;
    let pid = task.member("pid")?;
    pid.integer::<i32>()?;
    let mut values = Globals::default();
    values.set("OFF_PID", pid.byte_offset()?)?;
    Ok(values)
}
```

This contract requires an object built to consume `OFF_PID`. The starter
exports only `OWNER`. For several fields that have to succeed together,
use [`Resolver::checked`](../src/layout.rs) and `Globals::extend`.
Missing or ambiguous definitions must be handled before deployment.
Re-resolve after changing kernels.

**CO-RE is a different mechanism.** A compiler can emit instructions
with [relocation records](https://docs.kernel.org/bpf/llvm_reloc.html)
describing field, type or enum queries. A CO-RE loader interprets the
queries and patches the program against the target's types. RSL rejects
these records during binding. Enabling `btf` or `loader` cannot add that
support. Keep an object requiring CO-RE on a compatible loader or change
its source to use a supported explicit contract.

## Move from a plan to a running program

| Stage | What can fail | What to keep |
|---|---|---|
| `Image::parse` and `inventory` | Wrong format, malformed sections, unsupported families | The original trusted bytes |
| `Image::bind` | Incompatible overrides, byte order, unsupported relocations | A reusable plan. No kernel cleanup yet. |
| `Prepared::load` | Map or BTF creation, incompatible existing pins | The object and a record of pins the application owns |
| `Hook::load` | Target identity or verifier rejection | The original error and a local copy of any verifier log |
| `Hook::attach` | Unavailable event, kernel policy, incompatible target | The link for as long as events are wanted |
| Read and acknowledge | Backpressure, dropped events or a failed destination | An independent loss count and the last committed position |

Inspect verifier logs locally. They can disclose program details. Start
with the earliest failing instruction, check initialized stack bytes,
nullable lookups, allowed helpers and bounds. The [Linux verifier guide](https://docs.kernel.org/bpf/verifier.html)
explains why the verifier follows multiple paths. On a restart, verify
the meaning of the existing data as well as the ABI of any pinned map.
See [the recovery contract](../DESIGN.md) before reusing persistent state.

[Previous · Maps and events](maps.md) · [Toolkit coverage](coverage.md) · [Glossary](terms.md)
