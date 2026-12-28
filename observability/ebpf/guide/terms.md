# eBPF terminology

Read this as the path of one call. The names in code refer to the
[generated counter](first-program.md) or the [latency example](maps.md).

> The host links an object, creates a map and installs a program on a hook.
> A call triggers the program. The program updates the map. The host drops
> the link and reads the result.

## Who runs what?

| Term | Meaning here |
|---|---|
| BPF, eBPF | Berkeley Packet Filter and its extended instruction set. Linux uses the short name BPF in APIs such as the `bpf` syscall. RSL targets extended BPF. |
| Userspace, host, loader | The Rust process that prepares programs and reads results. In a guest test this process runs **inside** the VM. The physical machine also runs the build and QEMU. |
| Kernel, producer | Linux runs the small program on an event. It can increment a counter or emit an event. The example producer uses `core` with no allocator. |
| Hook, attachment | A hook is a place where a program can run. An attachment connects one verified program to one chosen target. The `Link` owns a reference to that connection. |
| Invocation, context | One execution and the kernel-provided input it receives. A tracepoint record and a probe register set have different layouts. |
| Helper | An operation Linux exposes to a BPF program, such as reading monotonic time or looking up a map key. Availability depends on the program type and kernel. |
| Verifier, JIT | The verifier checks the proposed program at load time. On supported configurations the just-in-time compiler translates accepted BPF instructions to native code. Verification cannot establish that the application counted the right event. |

## What did the compiler produce?

| Term | Meaning here |
|---|---|
| Target triple | `bpfel-unknown-none` emits little-endian BPF and `bpfeb-unknown-none` big-endian BPF. The userspace binary has a separate target such as `x86_64-unknown-linux-musl`. |
| LLVM bitcode, `llc` | The intermediate form produced by Rust and the LLVM tool that emits the BPF object. Only the build machine needs them. |
| ELF, section, symbol | The Executable and Linkable Format container, a named region in it, and a named definition. `count` is a function symbol in the section `tracepoint/syscalls/sys_enter_getpid`. |
| Entry, subprogram | An entry can be installed at a hook. A subprogram is code called by another BPF function. The linker includes each reachable function once per entry. |
| Relocation | A request to fill in a reference after compilation. For example, a reference to `CALLS` needs the descriptor Linux assigns to the map. |
| BTF | BPF Type Format metadata. The object's types describe the producer. The kernel's types describe that kernel. Type IDs are local to one source. |
| Binding, skeleton | A binding connects a name or layout to a Rust operation. A skeleton groups generated operations for an object. RSL [generates an `Observer`](bindings.md) with the globals, maps and programs of an object. The app supplies any target the program does not name, and owns the links. |
| CO-RE | Compile Once – Run Everywhere. A compiler records layout or type queries. [`Image::bind_for`](objects.md#apply-co-re-to-an-existing-object) resolves them against target BTF and patches the linked instructions. |
| Kernel function (kfunc) | A function of Linux that BPF programs may call, outside of the numbered helpers. It has no stable interface. [Check for it](kernel.md#support-kernels-that-lack-something) before you use it. |
| ABI | The binary contract between two participants. A counter's key width, value width, index and meaning are all part of the agreement. |
| Global, override | A data symbol in the object and an application-supplied value bound before loading. `OWNER` is an eight-byte read-only global. |
| `Image`, `Prepared`, `Object` | RSL's borrowed ELF index, its linked offline plan and a loaded instance with kernel resources. Object loading precedes program verification. |

## Where can a program run?

| Term | Meaning here |
|---|---|
| Syscall | A process asks the kernel to perform an operation. The examples issue `getpid` explicitly so each call crosses into Linux. |
| PID, TID, TGID | A thread ID identifies one task. The thread group ID is what a process normally sees as its PID. `pid_tgid()` packs TGID in the upper 32 bits and TID in the lower 32 bits, using the initial PID namespace. |
| Tracepoint, tracefs | A named kernel event and the filesystem describing events. The formatted event has a category, name, ID and field layout. |
| `struct_ops` | A structure of functions that Linux calls to do part of its work, such as congestion control. [Your programs](kernel.md#hand-functions-to-the-kernel) take their places. |
| Raw tracepoint, `tp_btf` | Two interfaces to original tracepoint arguments. The BTF version resolves a typed kernel target. Neither uses the formatted tracefs record. |
| `fentry`, `fexit` | Kernel function entry and exit via BTF-identified tracing targets. The function must exist and be traceable on that kernel. |
| kprobe, kretprobe | Dynamic probes on kernel function entry or return. RSL attaches these by function name using perf events. |
| Perf event, PMU | A Linux event source and the performance monitoring unit exposing it. A software clock or hardware counter can drive a [sampling program](profiling.md). |
| Period, frequency | A period asks for an interrupt every N counter units. A frequency asks Linux to adjust the period toward N interrupts per second. Weight each sample by its actual period to estimate counter units. |
| Stack trace, stack ID | A chain of frames from the sampled instruction back toward its callers. The ID is a bucket in one map. Zero is valid. |
| IP, build ID | An instruction pointer is an address in one mapping. A build ID plus file offset can identify the same instruction after relocation. Linux may return a raw IP when it cannot obtain a build ID. |
| Symbolization | Associate a frame with a function name and byte displacement using the matching executable. A stripped or unsized symbol may leave the frame unresolved. |
| Uprobe, uretprobe | Run a handler at a userspace instruction or the return from a function. Linux identifies the executable by inode and file offset. |
| USDT, SDT note | User Statically Defined Tracing. A provider adds named application events. A note records one instruction and the argument locations for that site. See [the two-site example](userspace.md). |
| Probe semaphore | A dedicated 16-bit counter in a provider. The kernel can update it while a link is active so the application can avoid preparing unused arguments. |
| Attachment cookie | An integer the handler can read to identify which link fired. Two USDT sites can share code and still select different registers. |
| PIE, load segment | A position-independent executable can be mapped at different addresses. ELF `PT_LOAD` segments translate the stored addresses back to file offsets. |
| Ingress, egress | Incoming and outgoing traffic relative to the selected interface or group. A loopback datagram travels in both directions. |
| XDP, ifindex | Express Data Path, a receive hook. An interface index is a number local to a network namespace. Generic XDP runs in software. Driver mode needs device support. |
| TAP | A virtual Ethernet device. A guest process can write a test frame into its receive path to [check driver XDP](packets.md#check-driver-mode) without a physical network. |
| TC, TCX | Traffic control and its link-based attachment path. `TCX_NEXT` lets later programs in the chain run. See the [two-observer test](packets.md). |
| Socket filter | A program attached to a socket. Its return value caps the bytes delivered. Zero rejects a packet. |
| skb, `__sk_buff` | The kernel socket buffer and the context Linux exposes to certain BPF hooks. A packet's visible length can change as headers are processed. |
| Cgroup v2 | A hierarchy grouping processes and resources. Packet hooks observe sockets associated with the selected group and descendants. |
| Test run | `BPF_PROG_TEST_RUN` executes a verified program on supplied input. [RSL's packet tests](packets.md#test-a-synthetic-frame) use no live transmission unless you call [`send`](packets.md#choose-how-it-runs). Counters still change. |

## Where does state live?

| Term | Meaning here |
|---|---|
| Map | A kernel object shared by BPF programs and userspace. Examples use an indexed counter array, a key-value hash and a ring buffer. |
| Per-CPU | Each possible CPU has a separate value at the same key. `counter` samples and sums the values. Sampling during updates does not produce a simultaneous snapshot. |
| Ring, reservation, record | A bounded queue, space claimed by a producer, and the header plus payload it writes. Busy means writing continues. Discard means skip the reservation. |
| Backpressure, drop | A producer cannot reserve enough free space. A failed submission loses that event unless another part of the application retains it. Track loss independently of the ring. |
| Consume, publish, rewind | Advance the reader locally, release a complete prefix to producers, or return to the last published position. Rewinding does not undo external writes. |
| FD, ID, pin, bpffs | A process-local file descriptor, a kernel object's numeric identity, a persistent reference and the BPF filesystem that holds pins. A program pin keeps code loaded. A link pin keeps it attached. |
| Tail call, program array | A jump from one BPF program to a verified target held in a map. Execution can fall through if the jump fails. |
| Generation | A set of installed targets selected together. The [switch protocol](../src/switch.rs) stages an inactive set before activation. The application serializes writers. |

More detail is available in the [Linux BPF documentation](https://docs.kernel.org/bpf/),
the [RSL type codec](../../../codecs/btf/README.md) and the
[object and lifetime reference](../DESIGN.md).

[Guide](README.md) · [Hook examples](hooks.md) · [Toolkit coverage](coverage.md)
