# 7. Profile a CPU workload

A function probe counts each invocation. Sampling asks a different
question. When the thread is running, which call paths occupy it? A
**counter** chooses the quantity to measure. A **stack map** stores the
observed call chains. Each small sample record can carry a stack ID
instead of copying dozens of instruction addresses into a ring.

## Run the profiler

Follow the [guest toolchain setup](../README.md#run-the-example).
The demonstration uses software clocks, so a virtual hardware PMU is
unnecessary. The VM kernel needs perf events, BPF perf links, call
chain capture and stack trace maps. The runner builds the profiled
executable with frame pointers for the kernel's user stack walker.

```sh
uv run --no-project python observability/ebpf/guest.py --profile
```

The [host](../examples/guest/profile.rs) spends 180 ms in each workload
and checks detachment before draining. The
[Rust handler](../examples/latency/kernel/src/bin/profile.rs) first
checks the current thread. It takes two views of the same interrupt,
one raw and one with build IDs. Avoid adding their counts together.

| Pass | Request | What to look for |
|---|---|---|
| Fixed period | One sample per 1,000,000 ns of scheduled task time | `hot` attributes leaf frames to `rsl_profile_hot`. `max_depth` includes callers. |
| Adaptive frequency | 199 Hz on the software CPU clock | Fewer samples can account for a similar number of clock units. Check `hot_units`. |
| Missing frames | Skip 255 frames of a short stack | Each format reports `failed` equal to `samples`. Negative errors stay out of the ID table. |

On every pass check `interrupts = sent + lost`, `lost=0` and a final
`RSL_EBPF_PASS`. A timer need not fire a particular number of times.
The kernel may adjust its sampling interval or throttle the event.
The [recorded measurements](../benches/README.md#stack-profiling) show
one set of runs.

## Choose a counter and a rate

Use `loader` or the facade's `ebpf-loader`. The following handler
must be in a `perf_event` ELF section. Installation follows the thread
that calls `install` across CPU migrations. New threads do not inherit it.

```rust,no_run
use rsl_ebpf::loader::Object;
use rsl_ebpf::program::{Counter, Hook, Sampling};
# fn profile(app: &mut Object, run: impl FnOnce()) -> Result<(), Box<dyn std::error::Error>> {
let clock = Sampling::period(Counter::TaskClock, 1_000_000)?;
let link = Hook::PerfEvent(clock).install(app, "sample")?;
run();
drop(link);
# Ok(())
# }
```

* **Fixed period.** Count units per overflow. One million task-clock
  units is one millisecond. One million retired instructions is a
  different quantity. A zero period is invalid.
* **Frequency.** `Sampling::frequency(Counter::CpuClock, 199)?` asks
  Linux to adjust the period toward 199 Hz. Record the actual period
  for each sample with the context's `sample_period` method. It needs
  `Image::bind_for`.
  Sum these weights to estimate event units, or count records to
  describe the distribution of samples. Neither gives wall time spent
  blocked on I/O.
* **Source.** The software choices include clocks and major, minor or
  all page faults. Hardware choices include cycles, instructions,
  cache references and misses, branches and branch misses. PMU support
  varies. A failed hardware request leaves the choice of a software
  fallback to the application.
* **Domain.** Sampling defaults to user execution. Select
  `.mode(SampleMode::Kernel)` or `.mode(SampleMode::Both)` explicitly
  when appropriate. Hypervisor time remains excluded. This is separate
  from `Space::User` or `Space::Kernel`, which choose the stack to unwind.

The [perf event ABI](https://man7.org/linux/man-pages/man2/perf_event_open.2.html)
defines these counter units and rate modes. The perf event drives the
handler. The example transports data through the same [BPF ring](maps.md)
used by tracing programs. It needs no perf-event-array output buffer.

## Try hardware counters

After the clock example works, try the same producer and stack decoder
with hardware events. Use KVM with a virtual PMU that supports both
cycles and retired instructions.

```sh
uv run --no-project python observability/ebpf/guest.py --pmu --accel kvm
```

Look for `source: Cycles` with a period of 4,000,000 and
`source: Instructions` with a period of 5,000,000. Each pass profiles
the guest thread for 180 ms. Both stack formats should attribute samples
to the hot function. Check `sent`, `lost` and `failed` before using
`hot_units`. For instance, 200 cycle samples at this period represent
about 800 million cycles. An interrupt may arrive after the instruction
that crossed the threshold. The two passes profile different time
windows. Dividing their results would give an unreliable estimate of
instructions per cycle.

If the VM lacks a PMU, attachment can fail or produce no samples.
The test requires both event sources and never switches to a clock.
Use `--profile` separately to check whether the software path works.
See [recorded guest results](../benches/README.md#hardware-events).

## Watch an address

The same kind of program can run each time something writes a variable, reads
it, or executes an instruction. The processor watches the address, so the
program that it belongs to does not change:

```rust,no_run
use rsl_ebpf::loader::Object;
use rsl_ebpf::program::{Access, Hook, Sampling};
# fn watch(app: &mut Object, value: &u64) -> Result<(), Box<dyn std::error::Error>> {
let address = std::ptr::from_ref(value) as u64;
let link = Hook::PerfEvent(Sampling::watch(Access::Write, address, 8)).install(app, "used")?;
# drop(link);
# Ok(())
# }
```

This watches the calling thread. Choose another thread or a CPU with
`.within(…)`. With a CPU, this watches the same address in every process that
runs there. For a variable of the kernel, choose `.mode(SampleMode::Both)` and
attach once for each CPU. That works on x86-64, arm64 and 64-bit PowerPC.

Other processors can do less. PowerPC watches variables, but not code. On 32-bit
ARM before version 8, choose `Access::ReadOrWrite` or `Access::Execute` and a
thread: Linux refuses to watch only writes, a whole CPU, or an address of the
kernel. If you try this on 64-bit PowerPC in QEMU, choose
`SampleMode::Both`, as QEMU 11.1 never reports a watch of `SampleMode::User`.

In the handler, `ctx.address()` is the first watched address. It works for page
faults too: with `Sampling::period(Counter::PageFaults, 1)?`, it is the address
that was missing in memory. Like `sample_period`, it needs `Image::bind_for`.

Processors have few watchpoints, four on x86-64, and debuggers use the same
ones. If none is free, or the machine has none, Linux refuses to attach.
[This test](../examples/guest/watches.rs) watches variables, a function, page
faults and the clock of the kernel:

```sh
uv run --no-project python observability/ebpf/guest.py --watches
```

## Ask for precise samples

A processor often stops some instructions after the one that crossed the
threshold, so a profile blames a neighbor. Many x86-64 processors can do better
if asked:

```rust,no_run
use rsl_ebpf::program::{Counter, Sampling, Skid};
# fn main() -> Result<(), Box<dyn std::error::Error>> {
let cycles = Sampling::period(Counter::Cycles, 1_000_000)?.precise(Skid::TryZero);
# Ok(())
# }
```

In the handler, `ctx.ip()` is then the address of the instruction that caused the
sample. It needs `Image::bind_for`. Stacks do not become precise, as Linux still
takes them where the processor stopped.

Linux refuses to attach if an x86-64 processor cannot do it, and few virtual
machines can. For software clocks and on other processors, it ignores the wish.

If the program skips frames of a stack, skip one more. Linux puts a marker
before the first function here, and `Frames` omits it when it is still there.

Many AMD processors cannot choose between the kernel and applications here, and
Linux answers `EINVAL` in every mode. Add `.settings(0, 1)` to let Linux drop the
other samples instead. Each kind of counter defines these two words for itself.
The files in `/sys/bus/event_source/devices/<PMU>/format` list the choices, this
one as `swfilt` of `ibs_op`.

The [`precise` example](../examples/precise/main.rs) compares the modes on a loop
of its own. On a Zen 4, most plain samples name the one instruction behind the
division, and the precise ones spread over the loop. That processor has no
`Skid::Zero`. [Run it on a real machine](#run-an-example-on-a-real-machine).

## Look at the branches before a sample

Many processors keep the last 8 to 64 branches that they took. These records
show how the program reached a place, without frame pointers. Ask for them
together with a hardware counter:

```rust,no_run
use rsl_ebpf::program::{Branches, Counter, Sampling};
# fn main() -> Result<(), Box<dyn std::error::Error>> {
let cycles = Sampling::period(Counter::Cycles, 1_000_000)?.branches(Branches::ANY);
# Ok(())
# }
```

The handler copies them into its event, the newest first:

```text
#[perf_event]
fn sample(ctx: Context<PerfEvent>) {
    if let Some(mut event) = SAMPLES.reserve() {
        event.count = match ctx.branches(&mut event.branches) {
            Ok(count) => count.into(),
            Err(errno) => errno,
        };
        event.submit();
    }
}
```

Each [`Branch`](../src/branch.rs) has the address it came from and the one it
went to. Many processors also record whether they guessed it right and how many
cycles passed. Read only the first `count` places. The others hold whatever
was in that memory before.

While such an event is active on a CPU, other programs there can take the
record with `producer::branch_snapshot`. A probe can thus see what led to its
function. The event above follows one thread, so use the snapshot only in that
thread. Elsewhere it returns old records and no error. Linux offers this on
processors of Intel and on newer ones of AMD. The latter also return places
without a branch, whose `from` is zero.

Choose the probed instruction with care on AMD processors. Linux replaces it and
then runs the original one alone, in a single step. On a Zen 4, that step ends
the recording for the snapshots **and** for the samples of the event, without an
error. It does not happen where Linux can emulate the instruction, for example
`nop` or `push`. Static markers (USDT) are such a `nop`.

The [`branches` example](../examples/branches/main.rs) does both for a loop of
its own and prints the most frequent branches:

```sh
uv run --no-project python observability/ebpf/guest.py --branches
```

Virtual machines rarely pass these records on. Linux then refuses to attach,
and the example says so. An emulated POWER10 has them. Choose it with
`--machine powerpc64le`.

## Run an example on a real machine

Branch records and precise samples need a real processor. The two examples follow
only their own thread, and everything unloads when they exit. Build them with
their objects:

```sh
cd observability/ebpf
cargo build --release --features loader,build \
  --example branches --example precise --example compile
../../target/release/examples/compile examples/latency/kernel branches \
  nightly-2026-06-17 little /tmp/rsl-objects
../../target/release/examples/compile examples/latency/kernel profile \
  nightly-2026-06-17 little /tmp/rsl-objects
```

Then start each one as yourself with the two rights that it needs:

```sh
rights=-all,+bpf,+perfmon
sudo setpriv --reuid="$(id -u)" --regid="$(id -g)" --init-groups \
  --inh-caps="$rights" --ambient-caps="$rights" --bounding-set="$rights" \
  ../../target/release/examples/branches /tmp/rsl-objects/branches
```

A probe of a single function would also need `CAP_SYS_ADMIN`. The example uses
`#[uprobe_multi]` and `Hook::UProbes`, which do not, even for one function.

## Declare a map and preserve failures

```text
use rsl_ebpf::producer::{StackTrace, map};
use rsl_ebpf::stack::Format;

#[map]
static STACKS: StackTrace<32> = StackTrace::new(8192, Format::Addresses);
```

The type parameter limits a trace to **32 frames**. The argument is
**8,192 distinct stacks**, subject to hash collisions. Increasing
depth costs memory at every slot. At this capacity and depth, address
values occupy 2 MiB and build-ID values 8 MiB before kernel overhead.
Check `kernel.perf_event_max_stack` before increasing the depth.

In the [`#[perf_event]` handler](bindings.md#write-the-producer), call
`ctx.stack_id(&STACKS, Space::User, 0)`. The final argument
skips leaf frames. Start at zero. Retain the signed error if the helper
fails. A full map, an occupied hash bucket and an unavailable call chain
have different remedies. RSL uses full comparison and never asks the
kernel to overwrite a different live trace on collision.

A successful ID is local to one map. **Zero is valid.** The Linux
[stack map implementation](https://github.com/torvalds/linux/blob/master/kernel/bpf/stackmap.c)
rounds the bucket table up to a power of two. An ID can therefore
exceed the requested entry count. Keep distinct maps' IDs separate.

## Read and symbolize after detachment

Aggregate the small records by map and ID, then look up each unique
trace. This example receives one signed result from the event decoder.
The scratch buffer can be reused across the entire profile.

```rust,no_run
use rsl_ebpf::loader::{Object, StackTraces, take};
use rsl_ebpf::stack::{Frame, Id};
# fn read(app: &mut Object, result: i64) -> Result<(), Box<dyn std::error::Error>> {
let stacks: StackTraces = take(app, "STACKS")?;
let mut scratch = vec![0; stacks.value_size()];
match Id::from_helper(result) {
    Ok(id) => {
        let frames = stacks.read(id, &mut scratch)?;
        let possibly_truncated = frames.is_full();
        for frame in frames {
            match frame {
                Frame::Ip(address) => println!("ip={address:#x}"),
                Frame::BuildId { id, offset } => println!("image={id:x?} file={offset:#x}"),
            }
        }
        if possibly_truncated { println!("reached the depth limit"); }
    }
    Err(error) => println!("stack capture failed with {error}"),
}
# Ok(())
# }
```

Frames arrive **leaf first**. `Frames::parse` is the allocation-free
decoder for saved native map bytes and requires no features. A build-ID
record carries a file offset in the matching object. Linux can return
an IP fallback for individual frames. To resolve both kinds for a PIE,
calibrate a function index with a known entry in that same mapping.

```rust,no_run
use rsl_ebpf::program::ProbeFile;
use rsl_ebpf::stack::Frame;
# fn locate(frame: Frame, live_entry: u64) -> Result<(), Box<dyn std::error::Error>> {
let file = ProbeFile::current()?;
let elf = file.image()?;
let symbols = elf.symbols()?.with_anchor("rsl_profile_hot", live_entry)?;
if let Some(location) = symbols.resolve(frame) {
    println!("{}+{:#x}", location.name, location.displacement);
}
# Ok(())
# }
```

Use an actual function pointer for `live_entry`. The index matches
sized direct ELF symbols, checks build IDs and leaves gaps unresolved.
It does no inline expansion or demangling. Preserve unknown frames
and the mapping identity with a profile. Each loaded library needs its
own index. Do not resolve a historical raw IP against a later process.

Stop writers before walking `next_id`, collect keys before deleting
them and retain each map until no outstanding sample refers to it.
A deleted key can be reused. If the profile has only one frame,
check frame pointers, unwind support, stack depth and the event domain.
A successful record submission alone cannot tell you whether the
unwinder produced a usable stack.
