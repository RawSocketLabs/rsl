# 3. Choose a hook

A hook answers **when should this program run?** A tracepoint has a named
event. A function hook follows a specific implementation. Start with a
tracepoint when it already describes the event you need.

## Try the same call seven ways

For a function or marker in your own executable, use the
[application probe walkthrough](userspace.md).
For periodic measurements or a hardware counter, see
[the sampling profiler](profiling.md).
For socket, interface or cgroup traffic, [follow a datagram](packets.md).

Use the [guest setup](../README.md#run-the-example). This exercise also
needs kernel BTF, the function tracing trampoline, the kprobe perf PMU,
and a traceable `getpid` implementation. All producers here are Rust.
The separate full guest suite also checks objects built with Clang.

```sh
uv run --no-project python observability/ebpf/guest.py --hooks
```

The [guest](../examples/guest/contracts.rs) installs one entry from
[the Rust producer](../examples/latency/kernel/src/bin/hooks.rs) at a
time. It calls `getpid`, reads that entry's counter, drops the link and
calls `getpid` again. Each line should end with `attached=1 after_detach=1`.
The second value is the cumulative total. It must stay at one.
A failure stops the run. One successful attachment says nothing about
the availability of the other six.

| Question | Program symbol | ELF section in the example | Explicit Rust hook |
|---|---|---|---|
| Did this thread enter `getpid`? | `event` | `tracepoint/syscalls/sys_enter_getpid` | `Hook::TracePoint { category: "syscalls", event: "sys_enter_getpid" }` |
| Did this kernel function start? | `entry` | `fentry` | `Hook::Function(function, &btf)` |
| Did it return? | `exit` | `fexit` | `Hook::Function(function, &btf)` |
| Can I probe function entry by name? | `probe` | `kprobe` | `Hook::KProbe(function)` |
| Can I probe the return by name? | `returned` | `kretprobe` | `Hook::KProbe(function)` |
| Can I inspect the original tracepoint arguments? | `raw` | `raw_tp/sys_enter` | `Hook::RawTracePoint("sys_enter")` |
| Can the verifier check these arguments against a kernel prototype? | `typed` | `tp_btf/sys_enter` | `Hook::BtfTracePoint("sys_enter", &btf)` |

`tp` is an alias for `tracepoint` and `raw_tracepoint` for `raw_tp`.
Several of the seven share a Linux program type. They all use the same host feature, `loader` or the
facade's `ebpf-loader`. No extra Cargo feature can make a missing kernel
facility available.

## Beyond the seven

These answer other questions about the kernel. Each has a producer
attribute with the same name, with `_` for `.`.

| Question | Section | Rust hook |
|---|---|---|
| Can one program see the entry and its return together (Linux 7.0)? | `fsession` | `Hook::Function(function, &btf)` |
| Can one link cover many functions? | `fentry.multi`, `kprobe.multi` and their return and session forms | `Hook::Functions(names, &btf)`, `Hook::KProbes(names)`, or `Hook::KProbeAddresses(addresses)` where several functions share a name |
| Can a program decide the result? | `fmod_ret`, `lsm`, `lsm_cgroup` | `Hook::Function`, `Hook::Lsm`, `Hook::LsmCgroup` |
| Can I list kernel objects without an event? | `iter` | `Hook::Iterator("task", &btf)`, then `link.read()` |
| Can I watch another BPF program? | `fentry`, `fexit` | `Hook::BpfFunction { function, program }` |
| Can I [change another BPF program](#replace-a-function-of-a-running-program)? | `freplace` | `Hook::BpfFunction { function, program }` |

An `fsession`, `kprobe_session` or `uprobe_session` program runs at the entry and again at the
return. `ctx.is_return()` tells which run it is. `ctx.shared()` is a number
that the first run must set for the second, such as the time of the entry.

A program can ask for permission to sleep. Add the word to the attribute, as in
`#[fentry(do_sys_openat2, sleepable)]`. The kernel permits it on some functions
only. `UserPtr::read_waiting` then loads memory that is missing, where
`UserPtr::read` fails. `AttachOptions` gives a link its cookie,
its place in a chain or the part of a list that an iterator visits. The
[section table](../DESIGN.md#hook-selection) has every kind.

Do not give a function the name of its section, as in `#[xdp] fn xdp`, or call
it `maps` or `license`. LLVM cannot tell the two apart, so the attribute refuses
such a name. It cannot see the other programs of the object: a function `tc`
next to one with `#[tc]` stops the build with `symbol 'tc' is already defined`.

## Walk over the elements of a map

A program for the iterator `bpf_map_elem` runs once for each element and can
change the value in place. It writes what the host should read.

```text
#[iter(bpf_map_elem)]
fn halve(
    ctx: Context<Iterator>,
    _map: KernelPtr<u8>,
    key: Option<Slot<u32>>,
    value: Option<Slot<u64>>,
) {
    if let (Some(key), Some(value)) = (key, value) {
        let number = value.get();
        if ctx.write(&[u64::from(key.get()), number]).is_ok() {
            value.set(number / 2);
        }
    }
}
```

Change a value only after a write that worked. When Linux has no room for the
output of an element, it runs the program again for the same one later.

The host names the map. Reading runs the program.

```text
let hook = Hook::Iterator("bpf_map_elem", &btf);
let options = AttachOptions::new().walk(Walk::Map(map.as_fd()));
let link = hook.install_with(&mut object, "halve", &options)?;
link.read()?.read_to_end(&mut bytes)?;
```

Linux refuses to attach a program that reads more than the keys or values have.
A program can read a key but not change it. `bpf_sk_storage_map` and `sockmap`
work alike for values that belong to sockets, and for sockets in a map. The
other iterators give a `KernelPtr`, whose address is zero in the last call.
The [test](../examples/latency/kernel/src/bin/walks.rs) has one program for
most of them.

## Replace a function of a running program

Mark a function `#[replaceable]` where another program may bring its own
version. Until then it works as written.

```text
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Visit { address: u32, port: u32 }

#[replaceable]
fn welcome(visit: &Visit) -> bool {
    true
}

#[xdp]
fn filter(ctx: Context<Xdp>) -> Verdict<Xdp> {
    let visit = Visit { address: 0, port: 443 };
    if welcome(&visit) { ctx.pass() } else { ctx.drop() }
}
```

The replacement can come from another object and another author. It names the
function and has the same parameters and result. A replaceable function without
a result needs Linux 7.1.

```text
#[freplace(welcome)]
fn only_https(visit: &Visit) -> bool {
    visit.port == 443
}
```

The host names the program. The original returns when the link closes.

```rust,no_run
# use rsl_ebpf::{loader::Object, program::Hook};
# fn replace(filter: &Object, rules: &mut Object) -> Result<(), Box<dyn std::error::Error>> {
let program = filter.program("filter").ok_or("no such program")?.fd()?;
let link = Hook::BpfFunction { function: "welcome", program }.install(rules, "only_https")?;
# Ok(()) }
# fn main() {}
```

`#[freplace(filter)]` replaces a whole program in the same way, if Linux has a
name for the structure behind its context, as for programs that receive packets.

Linux 7.4 replaces only what cannot sleep. If the program is `sleepable` or
`#[syscall]`, call the replaceable function inside `rcu(|| …)`.

Linux compares the names of structs, not their fields. RSL refuses one with a
different size as `ProgramError::Resized`. Fields that moved within the same
size go unnoticed, so share the definition. It also cannot tell `&` from
`&mut`. A replacement that writes where the original only reads breaks the
caller.

## Read an attachment

```rust
use rsl_ebpf::loader::Object;
use rsl_ebpf::program::{Hook, Link, ProgramError};

fn install(app: &mut Object) -> Result<Link, ProgramError> {
    let hook = Hook::TracePoint {
        category: "syscalls",
        event: "sys_enter_getpid",
    };
    hook.install(app, "event")
}
```

The section establishes the family. `"event"` selects an exported function
in the object. The two strings in `Hook` choose the kernel event. `Hook`
ignores a target in the section name, unlike the generated
[`Observer::attach`](bindings.md#what-the-build-produces). The smaller
[starter](first-program.md) exports `"count"` for the same event.

Return the `Link` to the owner of the observation. A temporary dropped
at the semicolon can leave the application running with no events.
`Hook::load` and `Hook::attach` split verification from attachment when
you need staging. BTF-based attachments must agree with the verified
target. A pin keeps a reference alive after the original handle closes.

## Check the input layout

- **Tracepoint.** The kernel builds an event record. For the example the
  description lives at `/sys/kernel/tracing/events/syscalls/sys_enter_getpid/format`
  on the target. Inspect the matching [trace event format](https://docs.kernel.org/trace/events.html)
  before decoding fields. The starter ignores the context entirely.
- **Raw and BTF tracepoints.** `sys_enter` covers every syscall. The
  [Linux 7.3 declaration](https://github.com/torvalds/linux/blob/v7.3/include/trace/events/syscalls.h#L15-L19)
  supplies registers and then the syscall ID. Both guest programs take
  them [as parameters](bindings.md#read-the-event) and compare the second to the number of `getpid`, for example [39 on x86-64](https://github.com/torvalds/linux/blob/v7.3/arch/x86/entry/syscalls/syscall_64.tbl).
  This slot and number belong to this event and architecture. They do
  not describe a formatted tracepoint record. Use `"sys_enter"` for the
  BTF hook. The loader adds `btf_trace_` when resolving the typedef.
- **Function tracing.** Resolve the function against the running kernel's
  BTF. Each processor has its own name for it. The guest tries `__x64_sys_getpid`,
  `__arm64_sys_getpid` and others, and then `__do_sys_getpid`, on a missing definition. An ambiguous definition is an error. Argument
  and return layouts follow that target's prototype.
- **Probes.** Entry and return are different directions. The context is
  architecture-specific register state. These programs ignore it. A return
  probe can miss an invocation before your code runs, so include
  [probe coverage](../src/counters.rs) in a loss budget.

Compile-time types cannot prove that a Linux target exists, allows tracing
or has a particular layout. Retain the owner filter, initialize all payload
bytes and validate the ABI whenever you change targets.

## Diagnose a failure

| Observation | First check |
|---|---|
| Offline inventory rejects the section | Compare its prefix with the [section table](../DESIGN.md#hook-selection). A name that Linux does not know fails here. |
| `ProgramError::Missing` | Pass the ELF symbol, including its exact spelling. Run the [offline inspector](objects.md). |
| `ProgramError::Mismatch` | Match entry versus return and the program family. With BTF, reuse the verified target. |
| BTF lookup fails | Use the target kernel's `vmlinux` BTF. Check the exact function or typedef and whether it is unique. |
| Verifier rejection | Read the stage, original error and bounded log, which quotes the source lines. Check context access, pointer lifetime and initialized bytes. |
| Verifier rejection on one machine only | [Load with strict alignment](#look-inside-the-verifier) on your own. |
| Perf attachment fails | Check CPU 0, tracefs and the event ID, or the kprobe PMU and kernel tracing policy. |
| Attach succeeds with a zero count | Check the link is live, the selected event actually fires and `OWNER` identifies the calling thread in the initial PID namespace. |

### Look inside the verifier

The error of a refused program has the verifier's reason. To see what it thinks of a program that it
accepts, ask for the log before you load:

```rust,no_run
use rsl_ebpf::loader::Object;
use rsl_ebpf::program::{Detail, ProgramError, Verifier};

fn check(object: &mut Object) -> Result<(), ProgramError> {
    let program = object.program_mut("count").ok_or(ProgramError::Mismatch)?;
    let settings = Verifier::new().strict_alignment().log(Detail::Summary);
    program.verifier(settings).load()?;
    println!("{}", program.verifier_log());
    Ok(())
}
```

- `Detail::Summary` tells how many instructions the verifier looked at, of at
  most a million. Watch this number if a program grows. `Detail::Steps` shows
  each step with what is known about the registers, which can be megabytes.
- `strict_alignment` refuses what fails only on machines that cannot read at
  any address, so you find it on x86-64 too.
- The other settings of [`Verifier`](../src/program/verifier.rs) are for tests of the verifier itself.

The [loader reference](../DESIGN.md#hook-selection) covers target
resolution, program IDs and recovery. The [Linux section catalog](https://docs.kernel.org/bpf/libbpf/program_types.html)
describes the same names for C programs.

[Previous · First observer](first-program.md) · [Next · Maps and events](maps.md) · [Glossary](terms.md)
