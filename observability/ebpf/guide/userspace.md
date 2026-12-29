# 6. Observe your own application

A request can spend most of its time in a parser without making a
syscall. To count calls into a function you own, attach a **uprobe**
at its entry and a **uretprobe** at its return. To count a meaningful
phase inside the parser, give the phase a stable event name with **USDT**
(User Statically Defined Tracing). A marker can survive a function rename.

## Run a provider and an observer together

Use the [Rust BPF and VM setup](../README.md#run-the-example). The
guest kernel needs the uprobe PMU, perf BPF links with cookies and
USDT reference counters. The guest contains the application and the BPF
object. It observes its own test function. No Clang or SystemTap headers
are needed for this command.

```sh
uv run --no-project python observability/ebpf/guest.py --userspace
```

The [provider and host](../examples/guest/userspace.rs) call
`rsl_work(41)` 1,000 times while the [handlers](../examples/latency/kernel/src/bin/userspace.rs)
are attached. Check `uprobe=1000 uretprobe=1000 usdt=2000`, `invalid=0`
and `RSL_EBPF_PASS`. Each call executes **two** sites of the same marker.
The guest also calls from a sibling thread, checks the returned value,
checks the semaphore before and after attachment and calls once more
after dropping the links. The counters must stop advancing.

| BPF section | Handler | What the guest verifies |
|---|---|---|
| `uprobe` | `enter` | First integer argument in RDI equals 41 |
| `uretprobe` | `leave` | Integer return value in RAX equals 42 |
| `usdt` | `phase`, cookie 1 | Provider `rsl`, event `phase`, unsigned eight-byte value in RDI |
| `usdt` | `phase`, cookie 2 | Same provider and event, result in RSI |

## Select the thread

Set a read-only global before verification. The default initializer
rejects all invocations. A producer that checks the identity first can
avoid reading another thread's arguments or recording its work.

```text
use rsl_ebpf::producer::{ThreadFilter, global};

#[global]
static OWNER: ThreadFilter = ThreadFilter::disabled();
```

In each BPF handler, return immediately when
`!OWNER.is_current()`. The test also counts rejected invocations in a
separate diagnostic slot. The host computes `ThreadFilter::key(process,
thread)` from IDs in Linux's **initial PID namespace**. The disposable
VM runs the provider as PID 1, TID 1. In a container, the local ID may
differ from the one seen by the BPF helper.

RSL uses a [perf event](https://man7.org/linux/man-pages/man2/perf_event_open.2.html)
for the caller with CPU -1 and inheritance off, unless
`Probe::within` names another process or everyone. The kernel
[uprobe filter](https://github.com/torvalds/linux/blob/master/kernel/trace/trace_uprobe.c)
can dispatch by shared address space. In the test VM four sibling
invocations reached the filter and none reached the measured counters.
Keep this check even when the observer and provider share a binary.

## Resolve a function and attach

Use the direct `loader` feature or the facade's `ebpf-loader`. Pass
the BPF *object* to `Image`. Open the *application* separately. A symbol
such as `rsl_work` names a function in the application. The strings
`enter` and `leave` name BPF programs in the object.

```rust,no_run
use rsl_ebpf::{globals::Globals, image::Image, producer::ThreadFilter};
use rsl_ebpf::program::{Hook, ProbeFile};
# fn observe(bytes: &[u8], process: u32, thread: u32, workload: impl FnOnce()) -> Result<(), Box<dyn std::error::Error>> {
let executable = ProbeFile::current()?;
let target = executable.function("rsl_work")?;
let mut globals = Globals::default();
globals.set("OWNER", ThreadFilter::key(process, thread))?;
let mut app = Image::parse(bytes)?.bind(&globals)?.load()?;

let entry = Hook::UProbe(&target).install(&mut app, "enter")?;
let exit = Hook::UProbe(&target).install(&mut app, "leave")?;
workload();
drop((entry, exit));
# Ok(())
# }
```

Use `ProbeFile::open` with the exact shared library loaded by your
application to target an exported function there. The provider must
remain immutable. The descriptor stays open during resolution and
installation, so replacing the pathname cannot redirect the probe.
Linux [identifies the instruction by its file offset](https://docs.kernel.org/trace/uprobetracer.html).
A symbol's virtual address and an address observed after ASLR are
different quantities. RSL checks ordinary and dynamic symbol tables,
then translates through a file-backed executable `PT_LOAD` segment.

The offline `elf` feature exposes `probe::Executable::parse` for i386,
x86-64, AArch64, RISC-V, s390x, 64-bit PowerPC with ELF ABI v2,
LoongArch64, 32-bit ARM, MIPS64 and 32-bit PowerPC. It accepts executable and shared ELFs. It rejects ambiguous
direct functions and GNU indirect functions. It does not guess a demangled
name, an inline site or a versioned alias.
Keep the symbol or add a marker if the optimizer removes the entry.

## Check every USDT site

A provider can put a different value in each register at different
occurrences of one event. Establish the contract before installing
the group. For example, this check matches the two sites in the guest.

```rust,no_run
use rsl_ebpf::probe::x86_64::{Argument, Source};
use rsl_ebpf::producer::x86_64::Register;
use rsl_ebpf::program::ProbeFile;
# fn inspect() -> Result<(), Box<dyn std::error::Error>> {
let executable = ProbeFile::current()?;
let event = executable.usdt("rsl", "phase")?;
assert_eq!(event.sites().len(), 2);
for (site, reg) in event.sites().iter().zip([Register::Rdi, Register::Rsi]) {
    let note = site.note().ok_or("missing marker")?;
    let expected = Argument { width: 8, signed: false, source: Source::Register(reg) };
    assert_eq!(note.x86_64_arguments()?, [expected]);
}
# Ok(())
# }
```

Use `executable.image()?.usdt()?` to enumerate markers. The parser
retains the exact expression. On x86-64, `-4@%edi` means a signed
four-byte argument, `8@$1` a literal and `8@-16(%rbp)` a memory
operand. On arm64 use `probe::aarch64` and `note.aarch64_arguments()`,
where `-4@w1`, `8@1` and `8@[sp, 16]` mean the same kinds of thing.
On riscv64 they are `-4@a0`, `8@1` and `8@16(sp)`, and on s390x
`-4@%r2`, `8@1` and `8@160(%r15)`. On PowerPC they are `-4@3`, `8@i1` and
`8@-16(31)`, where a plain number is a register, and on LoongArch `-4@$r4`,
`8@1` and `8@$r3,16`. On 32-bit ARM they are `-4@r0`, `4@#1` and
`4@[sp, #16]`, and on MIPS64 `-4@$4`, `8@1` and `8@16($sp)`. There is a module and a method for each.
The parser describes an address without reading it. Reject
locations you cannot safely interpret. Only use a fixed register read
when the producer and provider agree on the ABI. Rust's default ABI,
vector arguments and syscall registers can differ from this example.

For markers without semaphores, keep the links returned by
`let links = event.install(&mut app, "phase")?;`. The group uses one
verified program and a distinct link per site. In the handler
`ctx.cookie()` returns a one-based site number in order of
file offset. Recheck the ordering and expressions for each build.

### Counters and partial failure

A semaphore is a dedicated two-byte word in writable provider memory.
The kernel changes it as probes become active and retire. RSL checks
the file mapping, alignment, width and PMU format. That cannot establish
that a writable word belongs to this provider. By default installation
rejects those sites. The [guest provider](../examples/guest/userspace.rs)
defines its own counter, checks the note and uses the unsafe
`event.enable_semaphores()` opt-in. Only use it when the provider
guarantees the documented lifetime and asynchronous-update contract,
including any links kept alive by pins.

Linux looks for the semaphore by its place in the file. If two writable
segments of the program map the same page of the file, Linux takes the first,
and changes a word there that is not the semaphore. A linker can lay out a
static program like that. So align the semaphore's section to the largest page
size, as the guest provider does.

If the second attachment fails, the group releases the first link and
any program newly verified by `install`. A caller using `attach` keeps
its previously loaded program. Attachment is sequential, so earlier sites
can fire during installation. The guest temporarily limits descriptors,
forces a partial failure, checks retirement and then retries successfully.

## Diagnose a missing observation

| Symptom | Check |
|---|---|
| No function definition | Inspect your exact build with `llvm-readelf --symbols`. A stripped internal function may be absent. |
| Missing event | Compare the provider and event bytes with `llvm-readelf --notes`. A marker can have more than one definition. |
| Installation fails | Check procfs, the uprobe PMU under `/sys/bus/event_source/devices/uprobe`, the verifier log and link support on this kernel. |
| All calls filtered | Check the initial namespace TGID and TID and that the global is bound before load. |
| Returns trail entries | Check unwinding, nonreturning paths and dropped records. Keep a separate count for unmatched calls. |

See the [measurements](../benches/README.md#application-probes) for the
cost of resolving the provider and of executing four handlers per call.
