# Measuring an observer

The [host benchmark](toolkit.rs) measures linking, BTF and ring access
without attaching programs. The [guest benchmark](../guest.py) measures a
complete observer with two different producers on a real Linux kernel.
Run both from the workspace root. Keep benchmark timing out of CI pass/fail
criteria. Count mismatches and loss are always failures.

## Reproduce

The default host run needs only the normal stable Rust environment on Linux.
It uses the same hand-assembled ELF as the [linker tests](../tests/link.rs).

```sh
cargo bench --locked -p rsl-ebpf --features loader --bench toolkit
```

For the measured workload, follow the [toolchain setup](../README.md#run-the-example)
and build the example. Set `OBJECT` to the printed `latency.o` path. The two
environment variables are independent. If the BTF input lacks a recognized
`getpid` function or tracepoint typedef the corresponding timing is omitted.

```sh
uv run --no-project python observability/ebpf/guest.py --build-only
RSL_BPF_OBJECT="$OBJECT" RSL_KERNEL_BTF=/sys/kernel/btf/vmlinux \
  taskset --cpu-list 8 cargo bench --locked -p rsl-ebpf --features loader --bench toolkit
taskset --cpu-list 8-11 uv run --no-project python observability/ebpf/guest.py --bench --accel kvm
```

Adjust CPU IDs for the machine. For comparisons, keep the CPU set, kernel,
compiler, objects and workload fixed. Run without competing builds when
possible. Repeat across fresh boots and retain the individual logs. TCG
is useful for functional testing. Its timings include CPU emulation.

## Host results

The table reports nanoseconds per operation. The benchmark reads input
files before timing, uses `black_box` on inputs and results and includes
destruction of each result. It doubles iterations until a warm batch takes
at least 5 ms or reaches 2²³ iterations, then sorts 21 batch means.
The columns are observations 3, 11 and 19. They describe variation across
batches. Individual record latency percentiles require separate timing.

| Operation | p10 | Median | p90 |
|---|---:|---:|---:|
| ELF symbol index | 631 | 640 | 653 |
| Inventory from the index | 2,667 | 2,837 | 2,842 |
| Validate one override | 34.16 | 34.41 | 35.05 |
| Bind and link from the index | 7,037 | 7,462 | 7,527 |
| Parse and bind together | 7,842 | 7,849 | 7,921 |
| Inspect one ready ring header | 1.19 | 1.26 | 1.26 |
| Replay one 16-byte record | 2.22 | 2.26 | 2.36 |
| Produce and drain one 16-byte record | 6.36 | 6.39 | 6.70 |
| Reserve and commit one 16-byte user-ring record | 5.02 | 5.04 | 5.11 |
| Decode 32 address stack frames | 184 | 184 | 184 |
| Decode 32 build-ID stack frames | 266 | 274 | 278 |
| Parse kernel BTF | 2,045,619 | 2,140,599 | 2,150,164 |
| Resolve `task_struct.pid` | 426 | 440 | 445 |
| Resolve `pid` on a cached struct | 350 | 351 | 353 |
| Read a cached typed field | 1.00 | 1.05 | 1.05 |
| Resolve the `getpid` function ID | 191,572 | 202,579 | 203,343 |
| Resolve `btf_trace_sys_enter` | 142,791 | 149,631 | 150,093 |
| Resolve 1,000 kernel function IDs in one pass | 1,013,924 | 1,015,166 | 1,017,341 |
| Bind an ELF with one kernel function call | 3,120,561 | 3,127,777 | 3,134,491 |

[Full host output](host-samples.txt) includes iterations and batch summaries to three decimal places.

The 70,008-byte Rust ELF has two entries, three maps including read-only
data and one override. The BTF input is 7,033,453 bytes with 161,021 types
and 717,824 bytes of index storage. Cache the BTF index and resolved fields
outside the record loop. Function and typedef lookups check uniqueness
across definitions, and `Btf::function_ids` resolves many names in one pass.
Each ring batch uses 256 records on a 64 KiB memory file. Replay rewinds the
same unpublished batch. Push and drain publishes once per batch. The consumer
borrows a payload without decoding or copying it. These timings exclude
kernel producers, syscalls, wakeups and storage.

### CO-RE preparation

Build the [header-free fixture](../examples/guest/core.bpf.c) with a
BPF-enabled Clang. Use the target endianness of the host.

```sh
mkdir -p target
clang -target bpfel -O2 -g -Wall -Werror -c observability/ebpf/examples/guest/core.bpf.c -o target/core.o
RSL_CORE_OBJECT=target/core.o RSL_KERNEL_BTF=/sys/kernel/btf/vmlinux \
  taskset --cpu-list 8 cargo bench --locked -p rsl-ebpf --features loader --bench toolkit
```

Clang 23.1.8 produced an 8,368-byte object with 15 linked sites covering
all 13 relocation kinds. With the ELF and kernel BTF already indexed,
`elf.bind_for` took 1.532 / **1.541** / 1.550 ms (p10 / median / p90,
21 batches of four). This is a startup cost per object. It includes
linking, matching against 161,021 target types, patching and dropping
the plan. The first implementation inspected every named type and took
6.266 ms at the median on the same inputs. Filtering by kind before
reading names and reusing the candidate lists reduced this work.

### Application probes

Build and run the [self-observing provider](../guide/userspace.md).
Set `PROVIDER` to the printed `init` path. This object contains the
function, two marker sites and a semaphore.

```sh
taskset --cpu-list 8-11 uv run --no-project python observability/ebpf/guest.py --userspace --accel kvm
RSL_PROBE_IMAGE="$PROVIDER" taskset --cpu-list 8 cargo bench --locked -p rsl-ebpf --features loader --bench toolkit
```

For this 1,442,184-byte static PIE the host results in nanoseconds were

| Operation | p10 | Median | p90 |
|---|---:|---:|---:|
| Parse ELF and validate load segments | 141.5 | 143.1 | 145.4 |
| Resolve the exact `rsl_work` symbol | 11,331 | 12,000 | 12,064 |
| Resolve both USDT notes | 175.0 | 176.2 | 177.4 |
| Decode the first argument expression | 60.2 | 62.1 | 62.5 |

The last three rows reuse the parsed ELF or site. None includes file
I/O. A separate live smoke measurement timed 1,000 calls before and
during attachment. Each observed call ran two function probes and two
markers. The installation column includes verification and attachment
after the rollback exercise. Each row represents one guest boot. The
very small bare loop is a sanity check. These single runs describe the
fixture, with no claim about differences between kernel releases.

| Kernel | Install (ms) | Bare loop (ns) | Observed loop (ns) | Accepted / filtered / invalid |
|---|---:|---:|---:|---:|
| 7.3.8 | 4.528 | 1,212 | 5,105,489 | 4,000 / 4 / 0 |
| 7.3.9 | 4.506 | 1,192 | 5,042,714 | 4,000 / 4 / 0 |
| 7.3.11 | 4.529 | 1,191 | 5,111,377 | 4,000 / 4 / 0 |

### Stack profiling

Run the [profiling walkthrough](../guide/profiling.md) and use its
printed `init` path as `PROVIDER`. This build enables frame pointers.

```sh
taskset --cpu-list 8-11 uv run --no-project python observability/ebpf/guest.py --profile --accel kvm
RSL_PROBE_IMAGE="$PROVIDER" taskset --cpu-list 8 cargo bench --locked -p rsl-ebpf --features loader --bench toolkit
```

Host timings in nanoseconds include a full decode and iteration for each
synthetic 32-frame value. The second fixture has 21 build-ID frames and
11 IP fallbacks. Index construction uses an already parsed 1,515,688-byte
provider. Single lookups use the calibrated index and the same hot IP.

| Operation | p10 | Median | p90 |
|---|---:|---:|---:|
| Decode 32 addresses | 189.4 | 191.8 | 204.4 |
| Decode 32 build-ID slots | 277.5 | 279.5 | 286.3 |
| Build a function index | 84,519 | 91,580 | 123,519 |
| Resolve a known IP | 17.6 | 19.4 | 25.5 |

These are totals across three KVM guests (7.3.8, 7.3.9, 7.3.11), one
180 ms run per mode on each. Both formats covered the same interrupts
and reached ten frames for the two successful modes. The handler captured
both stacks and sent their IDs or signed errors and the current period in
one 24-byte record. No ring submissions failed. Counts depend on scheduling
and kernel throttling and are never exact test thresholds.

| Mode | Samples | Hot leaf | Estimated hot clock units (ns) | Helper failures per map |
|---|---:|---:|---:|---:|
| Task clock, 1 ms period | 539 | 538 | 538,000,000 | 0 |
| CPU clock, 199 Hz | 105 | 105 | 527,638,125 | 0 |
| Task clock, skip 255 | 538 | 0 | 0 | 538 × `-EFAULT` |

### Hardware events

The [optional PMU test](../guide/profiling.md#try-hardware-counters)
uses the same workload, handler, two stack formats and 180 ms window
for each event. The guest needs a virtualized hardware PMU.

```sh
taskset --cpu-list 8-11 uv run --no-project python observability/ebpf/guest.py \
  --pmu --accel kvm --kernel "$KERNEL"
```

| Guest Linux | Cycle samples at 4,000,000 cycles | Retired instruction samples at 5,000,000 instructions | Ring losses | Stack failures |
|---|---:|---:|---:|---:|
| 6.19.10 | 200 | 346 | 0 | 0 |
| 7.3.8 | 200 | 348 | 0 | 0 |
| 7.3.9 | 200 | 358 | 0 | 0 |
| 7.3.11 | 203 | 353 | 0 | 0 |

One boot per kernel. Both stack formats resolved all 2,208 sampled
leaves to `rsl_profile_hot` in this run. Counts vary with scheduling and
the PMU. These observations establish attribution and loss accounting
on the tested machines. They do not measure the accuracy of the virtual
counters or the cost of interrupt delivery. The runner also checks
that a further 12 ms of work after detach produces no samples.

### Generating Rust bindings

Enable `bindings` for two additional build-time measurements. Build the
[standalone observer](../guide/first-program.md) first. Set `OBJECT` to
the binary named `count` alongside Cargo's generated `count.rs`. The
following uses the same kernel BTF as the field benchmarks above.

```sh
RSL_BPF_OBJECT="$OBJECT" RSL_KERNEL_BTF=/sys/kernel/btf/vmlinux \
  taskset --cpu-list 8 cargo bench --locked -p rsl-ebpf --features loader,bindings --bench toolkit
```

| Operation on a parsed input | p10 ns | Median ns | p90 ns |
|---|---:|---:|---:|
| Inventory the 45,856-byte counter object | 1,512 | 1,520 | 1,531 |
| Inventory and emit 1,275 bytes of Rust accessors | 2,525 | 2,539 | 2,574 |
| Select `task_struct.pid` and `tgid` and emit 684 bytes of Rust | 1,339 | 1,349 | 1,370 |

This object has one entry, one exported map, one internal data map and
one scalar override. The source length excludes the extra `OBJECT`
constant supplied by `build::bindings`. Timings include allocation and
destruction of the generated string. File I/O, parsing, compilation,
target resolution and loading are separate operations. The starter
runs generation once per build, outside the event loop.

## Loopback datagrams

The [packet workload](../guide/packets.md) measures the full send,
receive and payload comparison on guest loopback. One IPv4 sender and
one receiver exchange 22-byte UDP payloads serially. The observed half
uses a socket filter, generic XDP, two TCX ingress observers, one TCX
egress observer and two cgroup skb observers. Each increments a separate
per-CPU counter. The baseline has no attachments.

```sh
taskset --cpu-list 8-11 uv run --no-project python observability/ebpf/guest.py \
  --packet-bench --accel kvm --kernel "$KERNEL"
```

Run three boots per kernel. Each boot alternates the order of eleven
pairs. The guest warms each half with
128 exchanges and times 10,000 more. Socket setup, program verification,
attachment, counter reads and teardown stay outside the timer. The
runner validates all 22 samples and the exact per-hook totals. No
threshold is imposed on elapsed time.

| Kernel | Baseline median ns/datagram | Observed median | Median paired increase | Paired range |
|---|---:|---:|---:|---:|
| 6.19.10 | 3,781 | 4,488 | 600 | −1,279 to 2,938 |
| 7.3.8 | 4,004 | 4,495 | 568 | −1,670 to 1,684 |
| 7.3.9 | 4,242 | 4,894 | 684 | −2,725 to 4,006 |
| 7.3.11 | 3,918 | 4,502 | 590 | −2,026 to 2,365 |

All 2,640,000 timed payloads arrived intact. Each attached counter
reported 10,128 per observed half, including warmup. Each baseline
counter stayed zero. Each row pools 33 pairs. The paired column takes
the median of the within-pair differences. The shared host had enough
timing variation for 20 of 132 pairs to have a negative difference.
The positive medians include all seven observers and their kernel paths.
Loopback cannot predict driver-mode XDP performance or isolate a single
hook.

## Per-CPU reads

The same `--packet-bench` run first creates a separate, stable two-CPU
map with values 1 and 2. A worker restricted to CPU 0 alternates between
two calls to `get` plus a saturating add and one call to `counter`. The
latter takes the packed lookup path. Each half checks the total of three
for 128 warmup reads and 2,048 timed reads. No packets are sent during
this measurement. No other reader contends for the buffer.

| Kernel | Two `get` calls, median ns/total | `counter` median | Median paired difference | Paired range |
|---|---:|---:|---:|---:|
| 6.19.10 | 1,796 | 917 | −883 | −3,196 to 1,414 |
| 7.3.8 | 2,126 | 1,029 | −970 | −1,857 to −450 |
| 7.3.9 | 1,940 | 1,045 | −883 | −2,853 to −439 |
| 7.3.11 | 2,213 | 1,066 | −963 | −2,713 to −403 |

One lookup was faster in 131 of 132 pairs. Linux 6.19 lacks
`BPF_F_CPU`. Its `get` calls each copy the full array and select a
slot. Initial detection of the unsupported flag happened before timing.
On the 7.3 kernels each `get` requests one value. Choose `counter` when
you need only the total and [`read`](../guide/maps.md#read-a-counter)
for repeated per-CPU samples. A two-vCPU result cannot establish costs
on a machine with hundreds of possible CPUs.

Recompute both tables in nanoseconds from the [12 boots](packet-samples.txt).
The last three columns are the median, minimum and maximum of the
within-pair differences.

```sh
cd observability/ebpf
uv run --no-project python - <<'PY'
from collections import defaultdict
from pathlib import Path
from statistics import median
import guest

runs = defaultdict(list)
for boot in Path("benches/packet-samples.txt").read_text().strip().split("\n\n"):
    label, *rows = boot.splitlines()
    runs[label.split()[1]].append(rows)

for kernel, boots in runs.items():
    assert len(boots) == 3
    for args in [("reads", 2048, "packed", "total", (3, 3)),
                 ("packets", 10000, "attached", "each", (0, 10128))]:
        series = [guest.paired_costs(rows, *args) for rows in boots]
        base, active, delta = [sum(column, []) for column in zip(*series, strict=True)]
        print(kernel, args[0], *map(round, (median(base), median(active),
                                         median(delta), min(delta), max(delta))))
PY
```

## Guest results

Each kernel boot runs 11 pairs, each with two fresh application processes.
Order alternates between pairs. Each process times 50,000 explicit
`getpid` calls before attachment and 50,000 observed calls in batches of
at most 256. The measured loop includes the calls, kernel hooks, waiting,
decoding and publication. Startup, teardown, sorting and printing are
outside it. A missing or extra record, pairing fault, stale timestamp or
producer drop fails the application. The runner checks the complete set
and order of runs before reporting any aggregate.

The detailed run below used Linux 7.3.8. The two producers have the same
thread filter and syscall workload. Kernel pairing saves one submission
and performs a hash insertion, lookup and deletion on every call.

| Per observed call | Userspace pairing | Kernel pairing |
|---|---:|---:|
| Records × payload bytes | 2 × 16 | 1 × 8 |
| Ring bytes including headers | 48 | 16 |
| Bare loop, median ns (min–max) | 354 (322–431) | 332 (322–433) |
| Observed loop, median ns (min–max) | 647 (638–869) | 753 (732–1,062) |
| Median of reported p50 intervals, ns | 160 | 190 |
| Median of reported p99 intervals, ns | 210 | 290 |

| Startup per process | Userspace median | Kernel median |
|---|---:|---:|
| Parse, validate and link | 104 µs | 98 µs |
| Instantiate, take maps and map the ring | 104 µs | 88 µs |
| Verify and attach both hooks | 661 µs | 840 µs |

Repeat the same command with `--kernel PATH` for each kernel build. The
last column subtracts userspace loop time from kernel loop time **within
each pair** before taking the median. Each value is in ns per call.

| Guest Linux | Userspace median | Kernel median | Median paired difference (min–max) |
|---|---:|---:|---:|
| 7.3.8 | 646.98 | 753.42 | +96.26 (64.51–217.27) |
| 7.3.9 | 644.90 | 726.05 | +86.79 (65.46–162.12) |
| 7.3.11 | 652.96 | 736.90 | +77.74 (65.37–238.76) |

All 3,300,000 observed calls produced complete pairs. The 4,950,000
submissions had zero drops. Kernel pairing used one-third the ring space
and took longer in all 33 pairs. Recompute the summaries from
[the raw samples](guest-samples.txt) with the same parser as the live run.

```sh
cd observability/ebpf
uv run --no-project python - <<'PY'
from pathlib import Path
import guest
for boot in Path("benches/guest-samples.txt").read_text().strip().split("\n\n"):
    print(boot.splitlines()[0])
    guest.report(boot.splitlines()[1:])
PY
```

Start with userspace pairing for this low-volume, single-threaded workload.
Measure the stateful variant if ring capacity is the constraint. Hook-to-hook
intervals include different work in each version. The experiment measures
neither intrinsic syscall latency nor sustainable throughput under load.
The host was shared. Each kernel was booted once. Boot, scheduling and CPU
frequency can change the results. Treat this run as an example. Establish
regression thresholds separately on a controlled host.

## Environment

Measured 2026-12-28 UTC on an AMD Ryzen Threadripper 7970X, Fedora x86-64
Linux 7.3.8-300.fc45, Rust 1.100.0, kernel Rust nightly-2026-06-17 with
LLVM `llc` 23.1.8, and QEMU 11.1.4 with KVM, two vCPUs and 768 MiB of RAM.
Guests used Fedora builds with suffix `-300.fc45.x86_64`, except
6.19.10 (`-300.fc44.x86_64`). CPU affinity was 8 for
the host benchmark and 8–11 for QEMU. Debug paths in the BPF objects
depend on the build location. SHA-256 identifies the specific inputs.

| Input | SHA-256 |
|---|---|
| Hardware event guest | `b94970ab6bfd91cc814db4dbe0856f8afca2e01711305101da8ccb3ebefe75a1` |
| Hardware event handler | `e84f9622633b3760aa5b44fa7355fafae87059513c2f049e44faf55ba643e4ff` |
| Packet and counter benchmark guest | `4c83644e01032bf796dccc513a8ca54fb722e8520c079bf6f7f9bb7c0f9495f3` |
| Packet observers | `724f175030e44b2104060ab504751323848f8a5856e80703d993c77e190fc817` |
| Standalone counter object | `fae8adf82c212481d708bd82657b1c845a1111da400d81cb03aa7dce919fd2db` |
| Profiled provider | `5598e759191b4db35493b7a84e00679d7bbd72f974cfc2d309caa43ac58ab485` |
| Profiling handler | `8b3235068617f9901ba7b95f220550aaf600c41d49a3188e0f2649fb98ac4520` |
| Clang CO-RE fixture | `530eee4d147cbb027cc9742b2089ecbb7a5a165c220ac70032c16186d82bd803` |
| Application probe provider | `4828a23416755d31f591e49dc98d90e2c8563b74830d12f10ae613057fd32e3f` |
| Application probe handlers | `5f00f0516ddc67f7707eb0890e397e4424353d3c2019e99244bc7e74787d97bd` |
| Rust entry and exit producer | `fcd8ce0fe2de30a1a4eda80a94e97e55f83f49d45c5e2d4cd3299c2d50d30de1` |
| Rust paired producer | `eb829b543623a8f9700036ca0451612ebbc2657f492461419a06e3f2846047cb` |
| Static observer | `0b697c0d9c4e22e5c3162f1570c65d61a5f9127074a7de7b13c5cfdb9b6e3dd5` |
| Kernel BTF | `8ee78a2802b6a34c917fd595578aecb1b26feca2a982cbcf17d730272a436819` |
