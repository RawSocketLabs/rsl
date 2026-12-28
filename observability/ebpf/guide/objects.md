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
    let count = inventory.programs.get("count");
    if count.map(|entry| entry.section) != Some(ProgramSection::TracePoint) {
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

## Apply CO-RE to an existing object

Consider a producer compiled with a small local definition of
`task_struct`. In the producer's type table, `pid` is at byte zero. On
a target kernel, hundreds of fields can precede it. A compiler can emit
a [CO-RE query](https://docs.kernel.org/bpf/llvm_reloc.html#co-re-relocations)
saying which instruction needs the real offset. The query refers to a
local type and a sequence of **local** member indices. RSL follows the
names in the target, including fields promoted through anonymous structs
and unions. A target can reorder fields or nest them differently.

Use the `elf` feature for this step. Supply trusted BTF bytes for the
actual target and its pointer width. The inspected file can come from a
different machine with the same byte order. A host that can inspect a
file might still lack permission to load programs.

```rust
use rsl_ebpf::btf::{Btf, PointerSize};
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Image, Prepared};

fn link_for<'a>(
    object: &'a [u8],
    kernel: &[u8],
    globals: &Globals<'_>,
) -> Result<Prepared<'a>, Box<dyn std::error::Error>> {
    let target = Btf::parse(kernel)?.with_pointer_size(PointerSize::Bits64);
    let plan = Image::parse(object)?.bind_for(globals, &target)?;
    for (name, program) in plan.programs() {
        for patch in program.core_relocations() {
            println!("{name} slot {} {:?} = {:?}", patch.instruction, patch.kind, patch.value);
        }
    }
    Ok(plan)
}
```

A plan owns the linked instructions. Keep the source ELF alive and reuse
the plan for that target. Bind again if the target changes. Each reported
slot indexes the final program, so a shared function can have a different
index in every entry. The plan never modifies the input ELF or target BTF.

### Load an object of a C compiler

The loader takes what Clang and GCC make of C, and what `bpf-linker` makes of
bitcode. `take`, `Hook` and the rest work as with a Rust object. These parts of
C have no counterpart in a Rust source:

| In C | What happens |
|---|---|
| `extern … __ksym` | The function or variable of the kernel is found by its name. With `__weak` it may be absent: its address is zero then, and the verifier refuses a call that the program can reach. |
| `bpf_name___v2`, a suffix after three underscores | If the kernel has no function with the whole name, the loader takes `bpf_name`, but only with the declared parameters. Declare both forms as `__weak` and test which one is there. |
| Global variables with `__arena` | They are at the start of the object's only arena. Take it as `Arena<T>`, where `T` has the same fields in the same order. |
| `__ulong(map_extra, …)` of an arena | The arena gets this address. Without one, the loader chooses. |
| `switch` and `goto *places[i]` with `-mcpu=v4` | They become [jump tables](first-program.md#use-newer-instructions). |

Some objects for libbpf are refused:

- With an address in `.rodata`, such as a `static const` list of labels.
  `bpf-linker` makes such a list of each `goto *`, so use a `switch` there. It
  also hides all functions that no `--export` names.
- With `__kconfig` variables. Make them `const volatile`, and
  set them with `Globals`, as above.
- With a structure of functions in `.struct_ops`. Write
  [that part in Rust](kernel.md#hand-functions-to-the-kernel).

[This source](../examples/guest/clang.bpf.c) uses all of the table, and
[this host](../examples/guest/clang.rs) loads it:

```sh
uv run --no-project python observability/ebpf/guest.py --clang
```

### Try the compiler fixture

Use Clang with its BPF backend, or GCC for BPF, and a little-endian 64-bit Linux target.
This [short producer](../examples/guest/core.bpf.c) writes **layout
answers**. It never reads the memory of a task. The build and inspection commands
work entirely offline given a target BTF file.

```sh
mkdir -p target
clang -target bpfel -O2 -g -Wall -Werror -c observability/ebpf/examples/guest/core.bpf.c -o target/core.o
cargo run --locked -p rsl-ebpf --features elf --example inspect -- \
  --target-btf /sys/kernel/btf/vmlinux target/core.o
uv run --no-project python observability/ebpf/guest.py
```

The inspector assumes eight-byte pointers. Its output includes
`FieldByteOffset` for `pid`, `TypeSize` for the entire task, and
`EnumValue` for the array map kind. Compare `TypeIdLocal` with
`TypeIdTarget`. The numbers can differ even when the names are identical.
In the last command the [full guest](../README.md#linux-integration-tests)
runs the same fixture against its **own** BTF. It checks each result
against independent lookups and verifies the optional branch.

| Operation | If no candidate matches |
|---|---|
| Field, type or enum constant exists, or type structurally matches | `Some(0)`, so the producer can select another path |
| Target type ID or size | `Some(0)` |
| Local type ID | The local declaration ID, independent of target candidates |
| Field offset, size, sign, shifts or enum value | `None`. The instruction becomes an invalid helper call. The verifier must establish that this branch is unreachable. |

In the fixture, a deliberately missing field produces an existence value
of zero and an unavailable offset. The verifier eliminates the guarded
access. The producer writes 42 from the other branch. If every field is
required, reject any `None` in the report before loading. Check required
existence results separately. A legitimate offset or enum value can be zero.

### Which mechanism should I use?

- A Rust producer you own asks [by name](kernel.md) with `field!`. Binding
  checks that the member exists with the size of the Rust type. A Rust
  declaration of the structure alone does not cause LLVM to emit CO-RE.
- For compiler-emitted `.BTF.ext` records, `bind_for` applies all 13
  field, type and enum operations. Keep the matching local `.BTF` and
  symbols in the ELF. `bind` without a target rejects those records.
- `TypeExists` checks compatibility. `TypeMatches` also checks layout
  requirements such as field types, array dimensions, integer width and
  signedness, prototype arguments and enum names. A successful match
  does not promise identical offsets or enum numbers.

The [loader contract](../DESIGN.md#object-support) describes accepted
instructions, candidate conflicts and limits. Use one standalone target
BTF. Module and split BTF resolution are outside this path.

## Move from a plan to a running program

| Stage | What can fail | What to keep |
|---|---|---|
| `Image::parse` and `inventory` | Wrong format, malformed sections, unsupported families | The original trusted bytes |
| `Image::bind` or `bind_for` | Incompatible overrides, byte order, ambiguous target, unsupported relocations | A reusable plan. No kernel cleanup yet. |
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
