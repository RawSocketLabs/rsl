# 8. Generate typed bindings

Rename the counter in [your first observer](first-program.md) from
`CALLS` to `REQUESTS`. Fix both uses in the producer and run `cargo check`
in the host. Rust points to `app.calls`. Change it to `app.requests`.
The host now compiles against the new object. That feedback loop is
the main reason to generate bindings.

## What the build produces

The starter has three inputs to Cargo. The kernel package depends on
`rsl-ebpf` with no features. The host uses `loader`. Its **build dependency**
uses `build` and `bindings`. These are independent because the producer,
build script and host can run on three different architectures.

The [starter's build script](../starter/build.rs) compiles `count` and
writes `count.rs` beside it. The [host](../starter/main.rs) includes the
file in `mod observer`. Keep each object in its own module. Rebuild
from the producer when a declaration changes. Leave Cargo's output alone.

One generated type, `Observer`, covers the whole object:

```text
let plan = Observer::prepare(&Config { owner })?;  // offline
let mut app = Observer::load(&plan)?;              // creates the maps
let links = app.attach()?;                         // starts counting
let calls = counter(&app.calls, 0)?;
drop(links);                                       // stops counting
```

| Producer declaration | In the host | Rust checks |
|---|---|---|
| `#[global] static OWNER: ThreadFilter` | `Config { owner }` | Naming every global is the default. `..Config::default()` keeps the producer's values for the rest. `owner` has type `u64`, so a `u32` fails to compile. |
| `#[map] static CALLS: Counters` | `app.calls` | The field has type `PerCpuCounters`. |
| `#[syscall_enter(getpid)] fn count()` | `app.attach()?` returns `Links { count }` | The producer already names the event, so the host does not repeat it. |
| `#[kprobe] fn connect()` | `app.attach(Targets { connect: "tcp_v4_connect" })?` | Without a name, the host has to choose. A missing choice fails to compile. |

`attach` verifies every program before it attaches the first one. If any
step fails, nothing stays attached. Keep `Links` alive throughout
observation. Move a single link out to detach one program on its own.
After dropping them all, call `attach` again to resume with the same maps.
A call while the first `Links` is alive adds a second set, and most programs
then handle each event twice.

`Targets` lists only what the host has to supply. Application probes, USDT
sites, sampling rates, interfaces, cgroups and socket addresses always
belong to the host. If a program needs kernel types, `Targets` also asks
for the running kernel's `btf`. A USDT group returns one link per site. A
socket filter returns a fresh bound UDP socket that owns the attachment.

## Read events as values

Suppose the producer declares `#[map] static EVENTS: Ring<Latency>`. An ELF
map records no event type, so name it once in the build script. Both
packages include the file which defines the struct.

```text
// build.rs
let bindings = Generator::default().event("EVENTS", "crate::Latency")?;
rsl_ebpf::build::bindings(object, &bindings)?;

// src/main.rs
while app.events.wait(Duration::from_secs(1))? {
    while let Some(latency) = app.events.read()? {
        println!("{} ns", latency.nanos);
    }
}
```

This loop ends after a quiet second. `wait` also returns `false` for a
signal, so check your own stop flag there. `read` returns a copy and
acknowledges it on the next call. A record of another size is an error,
and the call after that continues with the next record.

Generation cannot tell whether `crate::Latency` is the type that the
program sends. Include the same file on both sides. To store records
durably before acknowledging them, use the
[borrowing reader](../README.md#read-and-recover) instead.

## Take single steps

The generated module also exports the pieces that `Observer` uses. Use them
to attach only some programs, change a map's capacity or reuse a pin.

| Piece | Purpose |
|---|---|
| `OBJECT` | The matching bytes for `Image::parse` |
| `globals::set_owner(&mut globals, key)?` | One checked override |
| `maps::take_calls(&mut object)?` | One typed handle, taken from a `loader::Object` |
| `programs::install_count(&mut object, "syscalls", "sys_enter_getpid")?` | Verify and attach one program to a target you name |

`Observer::prepare` returns the ordinary `image::Prepared`, so you can
inspect the plan, set capacities or pin paths and then call
`Observer::load`. An object with [CO-RE records](objects.md#apply-co-re-to-an-existing-object)
or one that [uses the kernel's functions and structures](kernel.md)
needs `prepare_for` and the target kernel's BTF, or `prepare_with` for
modules too. A ring loaded with a pin
path can have another reader. It has no `Events`, so leave out `.event(…)`.
If `load` fails after creating a pin, that pin remains.

Programs reached by a tail call need a filled `ProgramTable` and no hook
of their own. `Observer` attaches every program, so load such an object
with `Image` and [`loader::Object`](../DESIGN.md) instead.

**Where checks happen.** The compiler catches stale names, wrong argument
types and attempts to use a method from another context. The generator
cannot tell whether a `u64` represents nanoseconds or a thread key.
`bind` validates global widths and overlapping exports. A generated map
accessor checks the live kind, widths and flags, allowing a capacity
override. A failed check leaves the handle available. Linux verifies
each program and decides whether the selected target can be attached.

## Write the producer

Use the [counter](../examples/latency/kernel/src/bin/count.rs) for a
complete kernel package. Statics declare maps and globals. An attribute
on each function names its hook. The bodies are ordinary Rust.

```text
use rsl_ebpf::producer::{Counters, ThreadFilter};
use rsl_ebpf::producer::{global, map, syscall_enter};

rsl_ebpf::object!(license: "GPL");

#[map]
static CALLS: Counters = Counters::new(1);

#[global]
static OWNER: ThreadFilter = ThreadFilter::disabled();

#[syscall_enter(getpid)]
fn count() {
    if OWNER.is_current() {
        let _ = CALLS.increment(0);
    }
}
```

Write `object!` once per object with the license that applies. It also
supplies the panic handler that a `no_std` program needs.

Name the event as you would name a Rust item. The macro checks a system
call against its list, so a typo fails to compile. Other names depend on the
target kernel, which checks them when you attach.

| Observe | Write |
|---|---|
| A system call, by its name in `syscalls(2)` | `#[syscall_enter(execve)]`, `#[syscall_exit(execve)]` |
| Any other tracepoint | `#[tracepoint(sched::sched_switch)]` |
| A kernel function | `#[fentry(tcp_v4_connect)]` |
| A symbol that is not a Rust name | `#[kprobe("vfs_read.cold")]` |

The name becomes part of the ELF section name, and `Observer::attach` uses it.
Leave it out when the host decides at runtime, and `Targets` gets a field for
it. System call attributes always need one. An offset such as `"vfs_read+0x4"`
is also left to the host.

| Attribute | Try this |
|---|---|
| `syscall_enter`, `syscall_exit`, `tracepoint`, `raw_tp`, `tp_btf` | Compare [three representations of one event](hooks.md). |
| `kprobe`, `kretprobe`, `fentry`, `fexit`, `fsession` and the `_multi` and `_session` forms | Compare [function entry and return](hooks.md) in [the tour](../examples/latency/kernel/src/bin/hooks.rs). |
| `uprobe`, `uretprobe`, `usdt` | [Check the thread first](userspace.md), then read `ctx.cookie()` for USDT sites. |
| `perf_event` | [Capture a stack](profiling.md) with `ctx.stack_id(&STACKS, Space::User, 0)`. Preserve a negative helper result separately from the ID. |
| `lsm`, `lsm_cgroup`, `fmod_ret` | Refuse a call, as in the [function tests](../examples/latency/kernel/src/bin/functions.rs). |
| `iter` | List [kernel objects](hooks.md#beyond-the-seven) with `#[iter(task)]`. |
| `socket`, `xdp`, `tcx_ingress`, `cgroup_connect4`, `sk_lookup` and other packet and socket hooks | [Observe delivery](packets.md). Return `ctx.pass()` or `ctx.allow()` to change nothing. |
| `syscall` | Run code on demand with `ProgramFd::run`. |

There is one attribute for each ELF section of a program, with `_` in place
of `/` and `.`, apart from a few shorter names. The [crate documentation](../src/producer.rs) lists them.
Two options go last in the list: `sleepable`, as in
`#[lsm(file_open, sleepable)]`, and `frags` for XDP packets in several buffers.

An entry whose result decides something returns a `Verdict` of its family.
A missing one fails to compile and the message names the right call. Entries
that only observe return nothing.

## Read the event

Write the arguments you need as parameters. They are matched by position, so
start with the first.

```text
#[syscall_enter(openat)]
fn open(dfd: i32, filename: UserPtr<u8>) {
    let Ok(path) = filename.read_text::<128>() else { return };
    let _ = EVENTS.send(&Open { command: command(), path });
}

#[syscall_exit(openat)]
fn opened(result: i64) { … }
```

| Attribute | Parameters |
|---|---|
| `syscall_enter` | The arguments of the call |
| `syscall_exit` | The result, a negative error number on failure. On powerpc64 and mips64 pass it through `syscall_result` |
| `raw_tp`, `tp_btf` | The arguments of the event |
| `fentry` | The arguments of the function |
| `fexit`, `fsession` | All arguments of the function and then its result |
| `lsm`, `lsm_cgroup` | The arguments of the hook and then the decision so far |
| `iter` | The fields of `struct bpf_iter__<kind>` after `meta` |
| `netfilter` | The hook state and the packet |

For a system call the macro knows how many arguments there are and what the
kernel calls them. One too many, or a kernel name in the wrong place, fails to
compile. Other names are yours to choose and are not checked. The manual can
differ from the kernel, which calls the `pathname` of `openat(2)` `filename`.
The event's `format` file in tracefs has the kernel's names.

Nothing checks the types, or anything about a kernel function. Compare those
with the kernel you run on. A struct passed by value takes one parameter for
every eight bytes.

| Parameter | Receives |
|---|---|
| `i32`, `u64` and other integers up to 64 bits | The value. Use the width of the C type, so `i32` for an `int`. A wider type reads undefined upper bits: -100 can arrive as 4294967196. |
| `UserPtr<T>` | An address in the process. `read()` copies a `T`. |
| `KernelPtr<T>` | An address in the kernel, for the functions and events inside it |
| `Option<Slot<V>>` | The key or the value of a map's element, in an [iterator](hooks.md#walk-over-the-elements-of-a-map). `None` in the last call |

A pointer to `u8` also has `read_text::<N>()`. It returns a `Text<N>`, which
cuts long text off. `N` is a multiple of eight up to 128, because a program
has only 512 bytes of stack for all of its values. `command()` returns the
name of the current thread as a `Text<16>`.

Plan for a read that fails. Most programs cannot wait for memory that is not
loaded, so even a valid address can return an error. A `sleepable` one can
use `read_waiting()`. The process also chooses
its own names and paths. Print them with `{:?}`, which escapes control
characters, and do not base a security decision on them. Another thread can
change the memory after you read it.

[`execsnoop`](../examples/latency/kernel/src/bin/execsnoop.rs) puts this
together. It prints the process ID, thread name and path for each `execve`. The
[host](../examples/execsnoop/main.rs) has fewer than 100 lines. It shows
attempts, including those that fail, and it does not see `execveat`.

Every function can also take a `Context` of its family as the first
parameter, such as `ctx: Context<KProbe>`. A different family fails to compile.
Probes, packets, sockets, samples and ordinary tracepoints have only this parameter.

A probe at the start of a C function reads its arguments with `ctx.argument(0)`,
and one at the return reads `ctx.result()`. Both work on x86-64, arm64, riscv64,
s390x, PowerPC, LoongArch, 32-bit ARM and MIPS64. One object serves all
processors with the same byte order. s390x and 32-bit PowerPC need the
big-endian one. Bind it with `Image::bind_for`. They give `None` on another machine.
Cast a value to the type in the C declaration, as in `value as i32`.
To follow an address from a probe's register, use `UserPtr::from_address` or
`KernelPtr::from_address`.

The context knows only the family. `ctx.arg(i)` and the methods for one
processor, such as `ctx.x86_register(…)`, are `unsafe` because you must know what the target passes there.
`ctx.as_ptr()` leaves the layout and alignment to you as well.

## Call the kernel

What depends on the event is a method of its context. A TCX program can call
`ctx.load::<u32>(26)`, `ctx.store(…)` and `ctx.redirect(…)`, a cgroup program
`ctx.deny_with(errno)`, and a `sockops` program `ctx.set_socket_option(…)`.
Functions about the clock, the CPU and the current thread are in
`rsl_ebpf::producer`. The [crate documentation](../src/producer.rs) lists them.

For a value you want to see while you debug, write `print!("port %d", port)` and
read `/sys/kernel/tracing/trace_pipe`. The macro checks the number of values.
From Linux 7.0, `output!(Stream::Output, "port %d\n", port)` writes to a text that
belongs to the program, and the host [reads it](loaded.md#read-what-a-program-wrote).

`producer::raw` has all 211 helpers of Linux 7.3 as `unsafe` functions. Use it
for a helper that has no safe method yet. The kernel decides by the type and
license of a program which ones it can call.

## Declare the data

| Declaration | Use it for |
|---|---|
| `#[map]` with `Counters` | Per-CPU totals |
| `#[map]` with `HashMap<K, V>` | State kept between events |
| `#[map]` with `Ring<T>` | One type of event, sent to the host |
| `#[map]` with `Ring::overwriting` | [The newest events](maps.md#keep-the-newest-events), for the host to read after the fact with `Recent<T>` |
| `#[map]` with `UserRing<T>` | Records that the host sends [to a program](maps.md#send-records-to-a-program) |
| `#[map]` with `Arena<T>` | Lists and tables in [memory that the host shares](maps.md#share-memory-with-pointers). Name `T` with `.event("HEAP", "crate::Root")` |
| `#[map]` with `StackTrace<DEPTH>` | Call chains |
| `#[map]` with any [other kind of map](maps.md#find-the-right-map) | Arrays, queues, storage on a socket or thread, redirects and more |
| `#[global]` with `Global<u32>`, `Global<u64>` or `ThreadFilter` | A value which the host sets before loading |

Keys, values and events must be `Plain`. Integers and arrays of them
already are. Put `#[derive(Clone, Copy, Plain)]` and `#[repr(C)]` on your own
struct. The derive rejects padding, references and types with invalid bit
patterns, such as `bool`. Keep the struct in a file that both packages
include. [`Events`](#read-events-as-values) decodes records for you. For
bytes from elsewhere use the trait's `decode`.

```rust
use rsl_ebpf::Plain;

#[derive(Clone, Copy, Plain)]
#[repr(C)]
pub struct Latency {
    pub thread: u64,
    pub nanos: u64,
}

fn nanos(record: &[u8]) -> Result<u64, rsl_ebpf::WrongSize> {
    Ok(Latency::decode(record)?.nanos)
}
```

The attributes expand to paths that start with `rsl_ebpf`. If Cargo renames
the dependency to `kit`, add `extern crate kit as rsl_ebpf;` at the crate
root. A host that uses the facade and derives `Plain` needs
`use rsl::ebpf as rsl_ebpf;` in that module.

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

- `Generator::observer` returns `Observer` as a second string. Put it in
  the same module, with the object's bytes in a constant `OBJECT`.
- Only unique exported four- and eight-byte read-only values get
  setters. The arguments carry unsigned bits of the declared width.
  For hand-written exports, ensure the producer accepts the chosen
  bits. ELF symbol sizes cannot express a Rust validity invariant.
- Explicit object maps get accessors with the [handle for their kind](maps.md#find-the-right-map).
  Keys and values up to 4,096 bytes are byte arrays there. `typed()` turns
  them into your types. Other layouts get a checked `MapData` handle.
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
renames a dependency, compiles a host for every family, moves a field between
synthetic layouts and checks that common mistakes fail to compile. These
include a context of the wrong family, an argument in the wrong place and an
event with padding. See the [build-time measurements](../benches/README.md#generating-rust-bindings).
For verification and actual attachment, run the [live counter](first-program.md#run-the-live-test).

[Previous · Profile a CPU workload](profiling.md) · [Next · Follow a datagram](packets.md) · [Glossary](terms.md)
