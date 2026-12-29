# Native eBPF contracts

The [application guide](README.md) walks through an entire observer. This
reference describes the accepted compiler output, where kernel state starts
changing and what survives each failure. The live tests use Linux on x86-64, and on
emulated arm64, riscv64 and s390x processors.
[Hook selection](#hook-selection) lists the supported sections and what is
not proven yet.

## From bytes to a link

| Stage | Work | Side effects and lifetime |
|---|---|---|
| `Image::parse` | Check the ELF container and index exported scalar locations | Borrows the original bytes |
| [`bindings::Generator`](guide/bindings.md) | Write an `Observer` type and accessors from the inventory, or selectors for BTF members | Returns source text. No kernel, files or running compiler required |
| `Image::inventory` | Decode program families, explicit maps and global sections | No linking or kernel access. Returns owned declarations. |
| `Image::validate` | Check native order, unique names, section, width, extent and aliases | No patching |
| `Image::bind` | Validate, patch private data, normalize local BTF and link reachable code | Returns a reusable `Prepared` that borrows the ELF. The symbol index and overrides may be dropped. |
| `Image::bind_for` | Bind with a supplied target BTF, applying CO-RE queries before loading | The plan owns the patched instructions and per-entry relocation reports. The target BTF may be dropped. |
| `Image::bind_with` | The same for a kernel and some of its modules | The plan holds the kernel's object IDs of the modules, so it is for the machine that has them loaded. |
| `Prepared::load` | Load required BTF, create or open maps, initialize data, freeze read-only maps and publish requested pins | Returns an owned `Object`. No program runs yet. |
| `image::Program::jump_tables` | Show where a long `match` jumps to, for objects built with `Cpu::V4` | Loading makes one frozen map for each table. Linux keeps it with the program. Needs Linux 6.19. |
| `Hook::load` | Submit one entry and its reachable functions to the verifier | A `ProgramFd` can populate a tail-call table without attaching a hook. |
| `Hook::attach` | Attach a previously verified entry to the selected event or target | A `Link` holds the attachment. A pin counts as another reference. |
| `Token::create`, `Prepared::token` | Load with the permissions of a BPF file system, in a user namespace | The object keeps the token for programs and maps that come later. Linux ignores it for what it does not permit. |
| `Prepared::map_exclusive`, `signing_bytes`, `sign` | Keep a map for one program, or load a program with a PKCS#7 signature | Signed programs name maps by position, and the loader freezes those maps. Linux compares SHA-256 of the instructions, which the `crypto` crate computes. Needs Linux 6.18, and 7.3 for signed programs with maps. |
| `Program::load`, `test_run` | Verify an unattached packet entry and run it once with synthetic input | The caller supplies the output buffer. Map changes persist. |
| `ProgramFd::test` | The same with settings: runs, CPU, context, checksum, or live XDP frames | `send` puts packets into the network stack. |
| `UdpFilter::attach` | Create a fresh UDP socket, attach a verified filter, then bind | The socket owns the attachment. Its last close releases the filter. |
| `Traffic::attach`, `Route::attach` | Ask the routing socket of Linux for a filter or a route, which have no kernel link | `TrafficLink` and `RouteLink` remove it on drop, in the namespace of the attachment, and leave anything else in its place alone. A killed process leaves it behind. |

`Hook::install` combines `Hook::load` and `Hook::attach` for one entry.
`UdpFilter::install` combines `Program::load` and `UdpFilter::attach`.
Both release the verification handle they just acquired if attachment
fails. Loading an already verified program returns `ProgramError::Loaded`.
Call `program::unload` to drop that handle explicitly, or `Object::unload`
for all of them. Other links, pins, tables and observers can keep the
program loaded. Dropping a program descriptor does not revoke those
references.

Prepare once for repeated instances. Untouched data sections borrow their
bytes. The first override to a section copies just that section. Each
object shares immutable linked code with the plan and retains the original
map descriptors. During verification, descriptor numbers go into a private
instruction buffer. Taking a map and then closing it cannot redirect
verification to a recycled descriptor.

## Object support

The [ELF reader](src/image.rs) accepts relocatable, zero-based, 64-bit BPF
objects. Both byte orders work for inventory. Binding requires the native
instruction and scalar byte order. Preserve the symbol table, named entry
functions, nonzero function sizes and a NUL-terminated `license` or
`.license` section for executable objects.

- **Instructions.** [Linking](src/image/link.rs) follows LLVM
  [REL relocations](https://docs.kernel.org/bpf/llvm_reloc.html) and the
  [BPF instruction encoding](https://www.rfc-editor.org/rfc/rfc9669.html#section-3).
  `R_BPF_64_64` resolves map descriptors, global addresses and function
  pointers. `R_BPF_64_32` resolves calls. Same-section relative calls are
  also followed. Each named entry gets one copy of each reachable function,
  with adjusted call sites, callback offsets, function and line records.
  Linux takes line records only if each function has one for its first
  instruction, so a program with a gap there is loaded without any.
- **Data.** `.rodata`, `.data`, `.bss` and their dotted subsections use
  one-element arrays. Writable data keeps its compiler initializer and BSS
  starts at zero. The loader accepts only exported, unambiguous `u32` and
  `u64` overrides to read-only data. An override must match the declared
  width and cannot overlap another export. Matching duplicate bindings
  coalesce. Diagnostics omit the supplied values.
- **Explicit maps.** [Declarations](src/image/declarations.rs) use either
  the `maps` section's five native 32-bit words (kind, key and value widths,
  capacity, flags) with optional zero ID and pinning, or BTF `.maps`
  structures. Recognized fields are `type`, `max_entries`, `map_flags`,
  `pinning`, `key` or `key_size`, and `value` or `value_size`. Pointer targets
  give typed widths and local type IDs. Array lengths encode constants.
  Pinning by name requires the caller to supply a path.
- **Metadata.** [Object BTF](src/image/metadata.rs) supplies map types
  and function prototypes. The [borrowed codec](../../codecs/btf/README.md)
  exposes the original records. In a private copy, the linker resolves
  [DATASEC](https://docs.kernel.org/bpf/btf.html) sizes and offsets against
  ELF symbols, sorts variable entries by location and assigns `argN` names
  to unnamed real parameters. It preserves the variadic marker. A generic
  Rust tag such as `HashMap<u64, u64>` fails the [kernel identifier check](https://github.com/torvalds/linux/blob/v7.3/kernel/bpf/btf.c#L3120-L3124).
  The copy uses an anonymous struct or union for such tags. The original
  names, shared strings and member layouts remain intact.
  Use the running kernel's BTF separately
  for field resolution and tracing targets. IDs belong to one BTF source.

- **CO-RE.** [`Image::bind_for`](guide/objects.md#apply-co-re-to-an-existing-object)
  accepts native-order, 16-byte [Linux relocation records](https://docs.kernel.org/bpf/llvm_reloc.html#co-re-relocations)
  with one standalone target BTF. It supports all 13 operations. A local
  declaration selects candidates by kind and name, ignoring the last
  `___flavor`. Each successful query narrows candidates for that ID.
  Matching candidates must agree on the result and field position.
  The linker validates immediate ALU operands, wide constants and memory
  offsets at instruction starts. A memory width change requires an
  ordinary pointer or unsigned integer access. Unavailable accesses
  become invalid helper calls for verifier reachability checks.
  A site cannot also carry an ELF relocation. The report for each entry
  uses final instruction numbers, including copies of shared functions.

- **Kernel functions and variables.** An undefined symbol names a kernel
  function in a call and a kernel variable in an address. [The linker](src/image/kernel.rs)
  looks in the kernel first and then in the given modules, in order. It writes
  the BTF ID into the instruction. A call into a module also carries a
  position in the program's table of modules, and [verification](src/program.rs)
  opens the types of each by object ID.
- **Questions about types.** `field!`, `kernel_has!`, `kernel_enum!` and
  `kernel_size!` each leave a record in `.rodata.rsl.kernel`, with a kind,
  the size that the program expects and a path. Binding writes the answer
  into the record. The section becomes a frozen read-only map, so the
  verifier reads the answers as constants and skips what a check rules
  out. Same-named types of a kernel have to agree on the answer.
- **Things that the kernel lacks.** Binding fails, unless the same object
  checks for that name with `kernel_has!`. Then an absent function or
  variable becomes a call of a helper that does not exist, which the
  verifier must find unreachable. An absent member gets an offset outside of
  every address. If a whole type is absent, a check for it covers its
  members.

`Image::bind` requires an object that needs nothing from a kernel. Every path rejects unsupported
code relocations and unknown sections. There is no map-in-map initializer.
[`ModuleTypes`](src/loader/modules.rs) reads the types of a kernel module, so
that a hook can name a function inside it. The loader ignores the
target in a section name. Only the generated `Observer::attach` uses it,
as constants chosen at build time. A consumer that needs dynamic
kernel layouts can resolve fields from the matching kernel's BTF and supply
checked scalar offsets to its own program.

### Work bounds

| Input | Bound |
|---|---:|
| Object bytes | 32 MiB |
| Sum of section lengths, counting aliases separately | 64 MiB |
| Sections / symbols | 4,096 / 65,536 |
| ELF names / BTF identifier lookups | 1,024 / 512 bytes |
| Maps including data / named entries | 4,096 / 1,024 |
| Code relocations / decoded references | 262,144 each |
| CO-RE records / matching steps across the binding | 262,144 / 8,388,608 |
| CO-RE path indices / nested type comparisons or anonymous members | 64 / 32 |
| Eight-byte instruction slots per linked program | 1,000,000 |
| Linked instruction bytes across all entries | 32 MiB |

These limits bound offline work. Linux checks its own map limits, resource
accounting, program control flow, helper arguments and attachment policy.
Only load trusted artifacts. Review the expected inventory, requested
capacities and pin set before allocating kernel objects. Limit any file
read separately if the input size is unknown.

## Hook selection

The loader knows every program type and attachment type of Linux 7.4.
[`uapi`](src/uapi.rs) lists them, and the guest compares each list with
its kernel's type information. All kinds use the `loader` feature, or
`ebpf-loader` through the facade. The Rust producer needs no features.
See the [coverage table](guide/coverage.md) before porting.

Select by ELF **symbol** and an explicit target. The section determines
the kind of program. The target comes from the application, or from the
section when the generated [`Observer`](guide/bindings.md) attaches it. For
instance, `Hook::TracePoint { category: "syscalls", event: "sys_enter_getpid" }`
installs `enter` from either latency producer. The loader never infers
a different target after an error.

A section can end in `.s` for a program that may sleep, and `xdp` in
`.frags` for one that handles packets in several buffers. Neither changes
the kind. Run the test in the last column after the
[guest setup](README.md#run-the-example), as an option of
`uv run --no-project python observability/ebpf/guest.py`.

| ELF section | `Hook` | Target | Guest option |
|---|---|---|---|
| `tracepoint`, `tp` | `TracePoint { category, event }` | Event ID from tracefs | `--hooks` |
| `raw_tracepoint`, `raw_tp` and the writable `.w` forms | `RawTracePoint(name)` | Raw event name | `--hooks`, `--functions` |
| `tp_btf` | `BtfTracePoint(name, &btf)` | Unique `btf_trace_<name>` typedef | `--hooks` |
| `fentry`, `fexit`, `fsession`, `fmod_ret` | `Function(name, &btf)` | Unique defined function of the kernel or a module | `--hooks`, `--functions` |
| `fentry`, `fexit` | `BpfFunction { function, program }` | Function of another loaded program | `--functions` |
| `fentry.multi`, `fexit.multi`, `fsession.multi` | `Functions(names, &btf)` | Several defined functions | `--functions` |
| `lsm` | `Lsm(name, &btf)` | Security hook. Linux needs `bpf` in its `lsm=` list | `--functions` |
| `lsm_cgroup` | `LsmCgroup(name, &btf, fd)` | The same for one cgroup | `--functions` |
| `iter` | `Iterator(name, &btf)` | Kind of kernel object. Read it with `Link::read` | `--functions`, `--walks` |
| `kprobe`, `kretprobe` | `KProbe(name)`, `KProbeAt(name, offset)` | kprobe perf PMU and symbol | `--hooks`, `--functions` |
| `kprobe.multi`, `kretprobe.multi`, `kprobe.session` | `KProbes(names)`, `KProbeAddresses(addresses)` | Several symbols or addresses with one link | `--functions` |
| `uprobe`, `uretprobe` | `UProbe(&site)` | Executable file and function offset | `--userspace` |
| `uprobe.multi`, `uretprobe.multi`, `uprobe.session` | `UProbes(&sites)` | Several offsets in one file | `--functions` |
| `usdt` | `Usdt(&site)` or `event.install` | Static instruction, site cookie and optional semaphore | `--userspace` |
| `perf_event` | `PerfEvent(sampling)` | Counter, period or frequency, thread or CPU, precision, branches. Or an address to watch | `--profile`, `--pmu`, `--branches`, `--watches` |
| `xdp` | `Xdp(index, mode)` | Interface index and generic, driver, bound or hardware mode | `--packets`, `--xdp-driver`, `--network`, `--offload`, `--drivers` |
| `tcx/ingress`, `tcx/egress` | `Tcx(index)` | Interface index | `--packets`, `--network` |
| `netkit/primary`, `netkit/peer` | `Netkit(index)` | Primary device of the pair | `--network` |
| `cgroup_skb/…`, `cgroup/…`, `sockops` | `Cgroup(fd)` | cgroup v2 directory | `--packets`, `--groups` |
| `sk_lookup`, `flow_dissector` | `Namespace(fd)` | Open network namespace | `--network` |
| `sk_msg`, `sk_skb/…` | `SocketMap(fd)` | Socket map or socket hash | `--network` |
| `netfilter` | `Netfilter(place)` | Protocol, stage and priority | `--network` |
| `freplace` | `BpfFunction { function, program }` | A global function of a loaded program. RSL also compares the sizes of its structs | `--replace` |

Some kinds have no kernel link.

| ELF section | Use it with | Guest option |
|---|---|---|
| `socket` | `UdpFilter` for a fresh UDP socket, or `ProgramFd::attach_socket` | `--packets`, `--network` |
| `sk_reuseport`, `sk_reuseport/migrate` | `ProgramFd::attach_socket` on one member of the group | `--network` |
| `xdp/devmap`, `xdp/cpumap` | An entry of a device or CPU map holds the program | `--maps` |
| `lirc_mode2` | `ProgramFd::attach_infrared` | `--functions` |
| `syscall` | `ProgramFd::run` | `--functions` |
| `struct_ops` | `Object::struct_ops`, then `StructOps::attach` for a link. `Object::register` where the kernel refuses links | `--struct-ops` |
| `tc`, `action` | `Traffic::attach` for a `TrafficLink`, or `ProgramFd::test_run` | `--netlink`, `--network`, `--offload` |
| `lwt_in`, `lwt_out`, `lwt_xmit`, `lwt_seg6local` | `Route::attach` for a `RouteLink`. `ProgramFd::test_run`, except for the last | `--netlink`, `--network` |

**Proven only in part.**

- `XdpMode::Hardware`, `Program::load_on_hardware` and `Prepared::map_hardware`
  run in `--offload` with `netdevsim`. That driver takes programs and maps as a
  real network card does, but it never runs a program on a packet.

Tracefs is read under `/sys/kernel/tracing` with a debugfs fallback. The
tracepoint and kernel probe perf paths use CPU 0 and require it online. Kernels can
exclude particular symbols from tracing. BTF variants check their target
ID during verification, and again if using a separate `attach`. Share one
parsed kernel index across hooks. [The live assertions](examples/guest/contracts.rs)
resolve the available definition by name on each test kernel.

By default application probes open an event for the caller on any CPU, without
inheritance. `Probe::within` widens that to a process or to everyone. Linux can dispatch uprobes for a sibling sharing the address
space. Check the [thread filter](guide/userspace.md#select-the-thread)
first. The [offline resolver](src/probe.rs) translates the file-backed
part of a load segment, checks permissions and excludes indirect functions.
The [loader](src/program/userspace.rs) holds the same descriptor during
attachment. USDT groups verify once and create links in order. If a later
link fails, dropping the earlier links unwinds their reference counts.
Only a trusted provider can opt in to asynchronous semaphore updates.

By default the [sampling path](guide/profiling.md) opens a non-inherited task
counter on any CPU. `Sampling::within` selects another thread or a whole CPU. It requests no perf output buffer. The handler can
read the effective period and write records into a BPF ring or aggregate
them in maps. Software and hardware sources share the link lifecycle.
Linux validates counter availability, permissions and sampling limits.

The [packet API](guide/packets.md) requires exact section names. A
suffix may change a program type or its ABI. XDP and TCX take an
interface in the current network namespace. A new program goes last in its
chain unless [`AttachOptions`](src/program/options.rs) gives a position. A link never
replaces another program. `Link::update` changes the program of its own link, and `Link::update_from` does so only if the expected one is there. The cgroup descriptor is needed
at attachment, then the kernel link retains the target. A socket filter
uses `SO_ATTACH_BPF` on a new close-on-exec socket before its first bind.
An error closes the new socket and `install` rolls back verification.

The [test-run adapter](src/sys/packet.rs) makes one system call with an
explicit context for packets. It passes an output buffer only with its size
and verifies the returned size. The nonzero context fields also cause the
[legacy ABI](https://github.com/torvalds/linux/blob/v4.20/kernel/bpf/syscall.c)
to reject the request. This avoids using a kernel interface that predates
[bounded output copies](https://github.com/torvalds/linux/blob/v5.0/net/bpf/test_run.c). The adapter never retries with
an older attribute layout, including after `EINVAL` or `ENOSPC`.

## Map and event contracts

### Host operations

`take::<T>` removes a named handle only when the conversion succeeds.
Keep `Object::map` for shared inspection or `take_map` for a raw owned
handle. [The map adapters](src/loader/maps.rs) obtain the actual layout
from the descriptor and check the ABI before passing userspace buffers
to Linux. The map flags combine permanent flags from `bpf_map_info`
with `BPF_F_RDONLY` or `BPF_F_WRONLY` from the descriptor's access mode.
The loader requests the declared mode again on pin reuse. A pin alone
does not preserve the access restriction of its creator's descriptor.

| Map | API and guarantees |
|---|---|
| Hash, LRU hash, resizable hash, prefix trie | `HashMap<K, V>` takes `Plain` types and checks their widths. `take` reads and deletes in one step, which a trie does not offer. `MapData::lookup`, `update`, `delete`, `next_key` check slice widths at runtime. `Update::{Any, Insert, Replace}` retains existence semantics. `entries`, `drain`, `update_many` and `delete_many` handle many entries with one system call. |
| Array | Byte lookup and update or `Array<V>` with four-byte indices and exact values. `mapping::Array::from_map` checks geometry for mmap. Synchronization of raw views is the caller's responsibility. |
| Per-CPU array | `PerCpuCounters::get` selects one CPU. `read` fills a slice in `cpus()` order. `counter` sums all possible CPUs with saturation, including offline CPUs. Values can change during a copy. |
| Other per-CPU maps | `PerCpuArray<V>` and `PerCpuHashMap<K, V>` take and return one value for each possible CPU, in `cpus()` order. |
| Queue, stack, Bloom filter | `Queue<T>` and `BloomFilter<T>`. `pop` and `peek` return `None` for an empty queue. |
| Maps of maps, sockets, cgroups | `Descriptors<K>` stores a descriptor and reads back the ID or cookie that Linux shows for it. |
| Devices, CPUs | `DeviceMap` and `CpuMap` take an optional second XDP program, which must be loaded. |
| Storage on a socket, inode, thread or cgroup | `Storage<V>` is keyed by an open descriptor of the owner: a socket, a file, a pidfd or a cgroup directory. |
| Perf event array | `PerfArray::events` opens one buffer for each online CPU. Events of one CPU keep their order. `lost` counts dropped events once Linux reports them, with the next event that finds room. Dropping the reader empties the map. One handle can be filled once at a time. |
| Program array | `ProgramTable::set` takes a verified program descriptor. `program_id` reads a kernel ID and `clear` removes a target. |
| Ring buffer | `RingMap` rejects overwrite mode. `reader` requires exclusive ownership of consumption across all handles and pins. |
| Overwriting ring | `Recent<T>` copies records and checks after each copy that Linux had not taken the space back. Each reader has its own position, so several can share a ring. |
| User ring | `Object::sender` gives its only writer. `UserRingMap::writer` requires that nothing else writes, across all handles and pins. |
| Arena | `Arena<T>` is the only view of this process. It copies values and never lends them, and checks each `ArenaPtr`. The loader chooses the address, which is the same in every process, and gives the `T` at the start memory before programs run. |
| Stack trace | `StackTraces` checks key and value sizes, read access and the build-ID flag. `read` returns borrowed frames in a caller-provided buffer. Enumerate with `next_id` and delete only after draining. |

A missing key yields `io::ErrorKind::NotFound`. To read a whole map, use
`entries`: Linux copies whole buckets of a hash map, so a removed key does not
make it start again. A prefix map or a resizable hash map gives a weaker
promise, which its documentation states. On Linux before 5.6, or
before 5.13 for a prefix map, pass
`None` to `next_key` to start, then the previous key. Stop at `Ok(false)`.
Collect stale keys before deleting them. If a previous key disappears,
Linux may restart the walk. Bound walks in the presence of mutation.
A matching layout does not establish that an old value still has the
intended meaning.

Map creation also accepts declarations that only a kernel program uses,
such as the task-local storage map in the [C fixture](examples/guest/contracts.bpf.c).
The general byte API rejects special map kinds.

### Per-CPU lookups

The [counter adapter](src/loader/maps.rs) checks the live descriptor for
a per-CPU array with a four-byte key and eight-byte values. With flags
zero, [Linux sizes the result](https://github.com/torvalds/linux/blob/v6.19/kernel/bpf/syscall.c#L127-L134)
for every possible CPU with an eight-byte stride here. It [packs the
values](https://github.com/torvalds/linux/blob/v6.19/kernel/bpf/arraymap.c#L287-L312)
in ascending CPU order. No output length accompanies the user pointer.

At handle creation, RSL reads `/sys/devices/system/cpu/possible` for
CPU labels and separately sizes the buffer with the
[raw affinity syscall](https://man7.org/linux/man-pages/man2/sched_getaffinity.2.html).
The [native](https://github.com/torvalds/linux/blob/v6.19/kernel/sched/syscalls.c#L1191-L1215)
and [32-bit compatibility](https://github.com/torvalds/linux/blob/v6.19/kernel/compat.c#L134-L157)
paths reject any mask with fewer than `nr_cpu_ids` bits. The accepted
**capacity** bounds the number of possible CPUs. Neither the set bits,
the number online nor a file in the caller's mount namespace can establish
that bound. Use a real sysfs to associate the correct CPU IDs with slots.

Each handle owns a fixed, initially zeroed buffer, guarded by a mutex
for the duration of copying and decoding. The possible set stays fixed
across CPU hotplug. The unused suffix stays zero, so the saturating sum
can include it. `read` and `counter` normally use one lookup with no
per-call allocation. `get` first requests one value with `BPF_F_CPU`.
After `EINVAL` and a successful packed read the handle remembers to use
the CPU's ordinal for later calls. Other errors propagate.

If the size check fails, including at the limit of 1,048,576 CPU IDs,
RSL uses only single-CPU requests. On a kernel lacking that flag the
read fails. A failed read must never be counted as an observed zero.
The [guest test](examples/guest/packets.rs) exercises both ABI generations
with a reader restricted to one of two CPUs.

### Producer operations

[`Ring<T>`, `Counters`, `StackTrace<DEPTH>` and `HashMap<K, V>`](src/producer.rs) are map declarations
with a five-word ABI. The [BPF helpers](src/producer/helpers.rs) are compiled
only for BPF.

[`producer::raw`](src/producer/raw.rs) lists all helpers by number. A guest
test compares the numbers and names with the running kernel's own BTF. Safe
functions sit on top of it. One that depends on the event is a method of the
context, so most wrong combinations fail to compile. The kernel's rules are
finer than the context types, and the verifier settles the rest.

Linux names functions in BTF by the rules of C. The linker replaces every
other character in the name of a generic Rust function with `_`. ELF symbols
keep their names.

The [attributes](../ebpf-macros/src/lib.rs) come from a small procedural macro
crate. A declarative macro can emit the same symbols, but it has to wrap each
function in its own syntax, which hides the body from rustfmt and editors.
The attributes add only sections, symbols and a typed entry shim. They never
generate map code or read BTF. `rsl_ebpf_macros` cannot name its parent crate
reliably, so its output uses the path `rsl_ebpf` and a renamed dependency
needs an alias.

[`Plain`](src/plain.rs) covers keys, values and events. The derive rejects
padding, which could leak stack bytes or fail verification, and types with
invalid bit patterns, which would make decoding unsound.

- `Ring::send` copies one event with adaptive notification. Count every
  rejection in a separate map. Size the ring in bytes, power of two and
  at least one target page. Each record occupies `align_up(8 + payload, 8)`
  bytes. Linux never fills a ring completely, so the largest
  payload is the capacity minus 16.
- `UserRing::receive` calls a closure for each record that the host has
  committed. The host writes the payload and its length first and then moves the
  producer position with release ordering. One writer therefore never needs the
  busy bit which libbpf's writers use.
- `Arena` keeps its `T` 64 KiB above a multiple of 4 GiB. A program sees only
  the low half of an address, so it finds the `T` with a constant and zero is
  never a valid pointer. The declaration has the size of the `T` where Linux
  expects the address, and the loader replaces it. Pointers are integers in
  Rust, because LLVM's address spaces have no counterpart there. `slot` tells the
  verifier about the arena with one instruction.
- `Counters::increment` uses a wrapping per-CPU load and store. Use it on
  non-reentrant paths. Nested writers can lose increments. Keep producer,
  ring and application drop counts separate.
- `HashMap::update` and `delete` preserve negative helper errors. `get`
  is safe for four- and eight-byte integers because any bytes form a valid
  one. Linux does not promise an atomic copy into the map, so a read that
  races with a write can mix old and new bytes. For wider values the unsafe
  `lookup` returns a copy. Exclude replacement, deletion and writes to that
  key during the copy, including nested hooks and userspace. The
  [paired observer](examples/latency/kernel/src/bin/paired.rs) has one
  thread, a private map, non-overlapping calls and no live userspace writer.
  Large copies can exceed the kernel verifier's stack budget.

[Linux ring buffers](https://docs.kernel.org/bpf/ringbuf.html) expose
reservations in order. A busy header stops the reader, even when later
records are ready. The reader borrows payloads until local consumption
and publication. The compiler prevents publishing while the borrowed
payload remains in use. See [replay and durability](README.md#read-and-recover)
for the crash window and the fixed-prefix drain pattern.

### Timers, work and locks

Linux finds a timer or a lock in a map's value by the name of its type, such
as `bpf_timer`, and refuses to create the map if the place does not fit. The
compiler's BTF has the Rust names instead. So [`Plain::FIELDS`](src/plain.rs)
computes the places at compile time, `#[map]` leaves them in the section
`maps.fields`, and the loader writes a small BTF description of the value.
The other members have no names in it.

- Kinds of maps that Linux refuses fail to compile, and so does a copy of such
  a value to the stack.
- A pinned map is used again only if its fields are at the same places.
- The clock is part of the type `Timer<C>`, because an entry keeps the clock
  that it was first set up with. Linux does not tell which one that was, so
  remove a pinned map when you change the clock of its timers.
- The locked updates (`update_locked`, `replace_locked`, `update_many_locked`)
  leave the timer of an entry in a `HashMap` alone. Every other update stops it,
  as does each kind in an `Array` or `ResizableHashMap`.
- A closure becomes a function of its own. It cannot capture anything, since
  the stack is gone when it runs.
- `prepare` accepts `EBUSY`, which means that the timer or work is set up
  already. The last closure wins.
- Some kernel functions had a name with `_impl` and one more argument for a few
  releases, such as `bpf_wq_set_callback_impl`. The linker takes that one when
  the kernel lacks the plain name.

### Objects, lists and pointers

Linux checks every object that a program allocates against its type in BTF, and
finds lists, trees and pointers in it by names and tags that Rust cannot write.
The loader therefore describes these types itself.

- Every operation on an object reads a record of its type from the section
  `.rodata.rsl.objects`. The compiler keeps a record only if a program uses it.
  The loader adds the types and writes their IDs into the records.
- The name of a type for Linux is its Rust name and a hash of its module and
  position. Linux looks a name up in its own types first, so a plain `file`
  would mean the wrong thing.
- A list of objects that no program in the file uses is left out of the
  description of the value. Linux then treats its place as data.
- A pinned map with objects belongs to the type information it was made with.
  The loader takes that from the map if its bytes are the same, and refuses the
  map otherwise. This needs `CAP_SYS_ADMIN`.
- Dropping an `Owned`, `PerCpu`, `Task` or `Cgroup` releases it. The verifier
  refuses a program that loses one in another way, such as `mem::forget`.
- `Storage::set` refuses a value with a `UserPage`, also through a handle with
  another value type. Only the `unsafe` function `share` accepts an address.

### Views of varying size

Linux calls these dynptrs. It knows one by its place on the stack, and requires
that a program gives some of them back exactly once.

- [`Bytes`](src/producer/bytes.rs) therefore exists only during a closure. Rust
  may move any value that a function returns, and the verifier would no longer
  recognize it.
- Every path gives back a view of a ring event or a file, also after Linux
  failed to make it, because the verifier asks for that too.
- When a closure ends, a store clears the place of the view. The compiler uses
  it again for other values, and a helper may not write over a view. Before
  Linux 7.1 this makes the verifier refuse a `part` of a ring event.
- The position of a file view is shared by its copies, so `part` of one would
  move the other. `File` has no `part`.
- Reading a packet uses `bpf_dynptr_slice`, which copies only if the bytes are
  not in one piece. No reference to them leaves `read`, because every change of
  the packet invalidates them.

## Persistence and failure boundaries

Serialize writers for a pin directory. Use bpffs and ordinary procfs.
The loader checks the descriptor class via `/proc/self/fdinfo` before
interpreting kernel metadata. Linux's short, sanitized object names are
for display. Track identity by the chosen path, installation and live ID.

1. Set `map_pin_path` on explicit maps. A retained map must match type,
   key and value widths, flags, capacity and the places of timers, locks,
   lists and pointers. Change `map_max_entries` before loading if the intended
   capacity differs. Linux does not tell the NUMA node of a map, so an
   existing pin may be on another one. Internal data maps are private to the load.
2. The loader creates or opens all maps before publishing new pins.
   Failure partway through publication attempts to remove only pins from
   this load that still refer to the same map. Existing pins stay in place.
   This is best-effort rollback. An application must reconcile interrupted
   updates and pins left after later hook failures.
3. A pinned program stays loaded. A pinned link stays attached. To resume
   tracing, open `TracingProgram` with the expected program or BTF target,
   then inspect `state`. Reconnect only `Missing` after checking the
   installation's identity. Leave `Conflict` untouched. `PinnedProbe::open`
   verifies the probe type and optional ID. Supply the trusted direction
   because both directions share one Linux program type.
4. `inspect::Observer::new` or `from_link` holds an independent program
   descriptor. Compare stats only for the same installation and program
   ID. Runtime and run counts depend on kernel accounting. An unavailable
   skip count remains `None`. `inspect::programs`, `maps` and `links` find
   the objects of every owner by their IDs, and hold each one while they
   describe it. An ID is not used again soon, but keep the descriptor when
   the identity matters. [`switch::Control`](src/switch.rs) defines the
   two-slot replacement protocol when an application needs live updates.

[Linux system calls](src/sys.rs) (and its submodules under `src/sys/`) use
zero-initialized buffers and explicit offsets from the
[Linux BPF UAPI](https://github.com/torvalds/linux/blob/v7.3/include/uapi/linux/bpf.h).
All kernel UAPI struct offsets live under `src/sys/`. The routing-socket client
in [`src/sys/netlink.rs`](src/sys/netlink.rs) stays self-contained rather than
reusing `protocols/system/netlink` so the `loader` feature does not pull `bnb`,
`rustix`, and `zeroize` into static musl binaries and minimal host loaders.
Verification tries once without logging. For a verifier-related rejection
it retries with a bounded 256 KiB log. Keep the original error, inspect
`Rejection::log` locally and apply the application's disclosure policy.
Verifier diagnostics can include program details. A map that Linux 7.2 or
later refuses as invalid is created once more with a 1 KiB log, which
`loader::Error::Map` carries. Older versions leave that log empty.

## Diagnosing a run

| Symptom | Check |
|---|---|
| `--check` passes and compilation fails | The check runs Clippy on the BPF target. Check the pinned nightly's `rust-src`, `llc --version` and BPF backend availability. Select a compatible executable with `RSL_BPF_LLC`. |
| `inspect` works and `--link` fails | Confirm native byte order, supported sections and relocations. Keep local function symbols and BTF consistent. |
| BTF or program rejection | Inspect the stage, original kernel error and verifier log. Compare the object inventory with the declared ABI. |
| Tracepoint or probe cannot attach | Check tracefs, event ID, kprobe PMU, CPU 0 and the selected kernel's tracing configuration. |
| No records or a count mismatch | Check the full initial-namespace thread ID, attachment lifetimes, ring capacity and counter support. Never report incomplete latency percentiles. |
| Timed out or missing success marker | Inspect the serial log. Confirm the processor, a static executable, a bootable kernel and access to the console. Increase the per-boot timeout for emulation. |
