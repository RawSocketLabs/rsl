# Where RSL fits

Choose RSL today for a Rust observability application whose producer and host you
control. The [starter](first-program.md) builds without a separate BPF
linker. The [hook tour](hooks.md) verifies real attachments. The
[ring fixture](README.md#1-replay-a-record) lets you test the consumer
without booting Linux in a VM.

Use the [hook reference](../DESIGN.md#hook-selection) to find the ELF
section, host attachment and runnable guest test for every kind of program.
Check the object and target before porting an existing application.
For example, a program in `tracepoint/syscalls/sys_enter_getpid` can use
the RSL tracepoint path. If the same object also contains CO-RE field
relocations, use [`Image::bind_for`](objects.md#apply-co-re-to-an-existing-object)
with target BTF. Its hook family alone does not settle compatibility.

## Four ways to deliver the same observer

This comparison uses the public API documentation for the indicated
versions and the linked project guides. Only the RSL paths were exercised
here. Each row describes a way to count one thread's `getpid` entries,
assuming a compatible producer, thread filter and counter map.

| Toolkit | Build and select the entry | What the application owns |
|---|---|---|
| **RSL 0.3** | Rust, Cargo and LLVM `llc`. Mark the function with [`#[syscall_enter(…)]`](bindings.md#write-the-producer). Call `load` and `attach` on the generated [`Observer`](bindings.md#what-the-build-produces), or use [`Hook::TracePoint`](hooks.md#read-an-attachment). | The event ABI, link lifetime and loss checks. The starter supplies the two workspaces. |
| **[Aya 0.16](https://docs.rs/aya/0.16.0/aya/programs/)** | Rust producer with [attribute macros](https://docs.rs/aya-ebpf-macros/latest/aya_ebpf_macros/). Select a `TracePoint`, load it and attach it to the category and event. | Rust program and map types, plus the attachment's lifetime. The [book](https://aya-rs.dev/book/) and [project template](https://github.com/aya-rs/aya-template) cover setup. |
| **[libbpf](https://docs.kernel.org/bpf/libbpf/libbpf_overview.html) and [libbpf-rs 0.28](https://docs.rs/libbpf-rs/0.28.0/libbpf_rs/)** | Common workflow uses Clang for a BPF C source and [libbpf-cargo](https://docs.rs/libbpf-cargo/latest/libbpf_cargo/) for a Rust skeleton. A complete tracepoint section can supply the target during automatic attachment. | C producer, host configuration and lifetime of the generated skeleton or explicit links. Generated fields give the host named access to maps and programs. |
| **[RedBPF 2.3](https://docs.rs/redbpf/2.3.0/redbpf/)** | `cargo-bpf` and Rust probe macros. The host's [`TracePoint`](https://docs.rs/redbpf/2.3.0/redbpf/struct.TracePoint.html) exposes `attach_trace_point`. | Existing projects can retain their pinned compiler and matching build tools. The [upstream repository](https://github.com/foniod/redbpf) was archived in July 2023. Treat it as a historical design reference. |

## What changes a porting decision?

| Requirement | RSL today | Comparison and practical consequence |
|---|---|---|
| Kernel functions and events | Tracepoints, raw and BTF tracepoints, probes and function hooks, each for one or many functions, security hooks and [iterators](hooks.md#walk-over-the-elements-of-a-map). The guest reads all 18 kinds of iterator that Linux 7.3 has, and compares most with another source. Programs can [replace functions](hooks.md#replace-a-function-of-a-running-program) of other programs (`freplace`), also of programs from C. The guest replaces whole programs of 28 kinds and sees each replacement run, with another result where the kind has one. [Structures of functions](kernel.md#hand-functions-to-the-kernel) (`struct_ops`) such as congestion control and CPU schedulers. `bpf_dummy_ops` is left out: it is the kernel's test of itself, and cannot be attached | Compare [Aya program types](https://docs.rs/aya/0.16.0/aya/programs/) and the [libbpf section catalog](https://docs.kernel.org/bpf/libbpf/program_types.html). |
| Application functions and markers | [Uprobe, uretprobe and multi-site USDT](userspace.md) in the calling application, another process or all of them, checked file offsets, cookies and optional semaphores | RSL resolves a trusted executable or shared object. The producer filters sibling threads and validates the argument ABI. |
| Sampling and stack attribution | [Perf sampling](profiling.md) of a thread or a CPU, [watched addresses](profiling.md#watch-an-address), [precise samples](profiling.md#ask-for-precise-samples), recorded branches, stack maps with IPs or build IDs, ELF symbolization and explicit loss counters | Use the BPF ring for results, or a perf event array where a ring is not available. There is no DWARF unwinder. KVM on Linux 7.3.8 offers a guest neither the branch records nor the precise samples of a Zen 4, so both [ran on that machine itself](profiling.md#run-an-example-on-a-real-machine): precise samples with stacks, branches with samples, and `branch_snapshot` in a probe. The guest checks precise samples only with a clock, which attaches but gains nothing. No processor of Intel was tested. Compare [Aya maps](https://docs.rs/aya/0.16.0/aya/maps/) and [libbpf-rs coverage](https://docs.rs/libbpf-rs/latest/libbpf_rs/). |
| Packets and sockets | [XDP, TCX, socket filters and cgroup skb](packets.md), netkit, netfilter, socket lookup, socket maps, `SO_REUSEPORT` and every cgroup hook | RSL creates kernel links where Linux has them. A cgroup link always shares its hook with other programs. To forbid programs in the groups below, or let them replace yours, takes an older call that RSL leaves out. Programs in classic traffic control and [on routes](packets.md#attach-to-a-route) have none, so `TrafficLink` and `RouteLink` remove them when dropped. Socket lookup, `SO_REUSEPORT` and socket map programs [select or redirect to a socket](maps.md#find-the-right-map) from a map. Programs and maps can go [into a network card](packets.md#run-in-the-network-card), which is tested with a simulated one. The guest sends a packet straight into another network namespace with `redirect_peer`. XDP in the driver is tested with [cards that QEMU emulates](packets.md#check-drivers-of-network-cards), not with real ones. |
| Event arguments | [Typed parameters](bindings.md#read-the-event) for system calls, raw and BTF tracepoints, fentry and fexit | The compiler checks names and count for system calls only. Probes read arguments and results of C functions through the context, on x86-64, arm64, riscv64, s390x, PowerPC, LoongArch, 32-bit ARM and MIPS64. Fields of an ordinary tracepoint need an unsafe read. |
| Kernel layout changes | Borrowed BTF, typed members, explicit scalar bindings and all 13 CO-RE operations for standalone target BTF. A Rust producer finds members, sizes and enum values [by name](kernel.md) | [Aya's loader](https://docs.rs/aya/latest/aya/struct.EbpfLoader.html) and [libbpf](https://docs.kernel.org/bpf/libbpf/libbpf_overview.html) can discover kernel BTF. RSL takes it explicitly, so a build machine can check another kernel's layouts offline. |
| Kernel helpers | Safe functions and context methods over 124 helpers, and [`producer::raw`](../src/producer/raw.rs) with all 211 of Linux 7.3. Programs in the guest call every one | The rest needs `unsafe`. `branch_snapshot` returns records only on processors of Intel and newer ones of AMD, and few virtual machines pass those on. It ran on a Zen 4. The guest here checks only that it reports their absence. `Context::branches` returns real records in an emulated POWER10 guest, not in the others. `override_return` needs `CONFIG_BPF_KPROBE_OVERRIDE`, and the two IMA helpers need `CONFIG_IMA`. |
| Kernel functions and variables (kfuncs, ksyms) | [Any that BTF describes](kernel.md), in the kernel or in a module. Fedora's Linux 7.3.8 has 319 of these functions, and its modules have 31 more. Programs in the guest call 311 and 31 of them. Of the other 8, the guest attaches programs to 3, Linux itself calls 2 for every packet queue, the verifier refuses every call of `__bpf_trap`, and 2 release objects that only the test module of Linux makes. For those 2 the verifier accepts the calls, but nothing is there to release. The programs check what each call returned or changed. | A few have a safe form. Others are `extern "C"` declarations, whose types nothing compares with the kernel. Variables without BTF have no address here. |
| Shared state | [Typed maps](maps.md#find-the-right-map) on both sides for 33 of the 35 kinds of Linux 7.3, each used by a program and by the host in the guest. The kinds behind `struct_ops` and [jump tables](first-program.md#use-newer-instructions) are created for you | A program can only jump to an entry of an instruction array, not change one. The host can [read or change many entries](maps.md#handle-many-entries-at-once) with one system call. [Timers, queued work](maps.md#run-code-later) and [locks](maps.md#change-values-together) inside a value work, and so do [pointers, lists and trees](maps.md#keep-what-you-allocate). [Views](maps.md#handle-sizes-that-vary) (dynptrs) reach packets, events, values and files of any size. The host compares widths, not types. |
| Event processing | One consumer, borrowed records, deferred publication and replay of an unpublished prefix. A ring can also [keep the newest events](maps.md#keep-the-newest-events) for a late reader | The host can also [send records to a program](maps.md#send-records-to-a-program). A ring-buffer API in a different toolkit does not imply the same acknowledgment behavior. Re-test the sink's retry and crash boundaries when moving readers. |
| Day-to-day development | Standalone Cargo project, [a generated `Observer` and scalar BTF selectors](bindings.md), typed producer declarations and native Linux handles | `Observer::attach` uses targets named in the producer and asks the host for the rest. The application names each ring's event type and handles logging. Arbitrary C structs are not generated. |
| Looking at a running system | [`inspect`](loaded.md) lists programs, maps and links of any owner, says where each link attaches and who else is at a hook, reads what a program wrote and counts its runs and time. The guest compares the answer for most kinds of link | There is no command-line tool. `bpftool` prints the same facts, and also disassembles. |
| User namespaces | [`Token`](containers.md) loads maps, types and programs with the permissions that the host gave a container. The guest checks XDP, `KProbes`, a structure of callbacks, functions of kernel modules, jump tables and pinned maps, and that a kind without permission is refused | Without a token, the guest also loads and attaches with only `CAP_BPF`, `CAP_PERFMON` and `CAP_NET_ADMIN`. The host side, which makes the BPF file system, is up to the container manager. Hooks that open a perf event [need the host](containers.md#what-stays-with-the-host). |
| Signatures | [`Prepared::sign`](signing.md) passes a PKCS#7 signature, and `map_exclusive` keeps a map for one program. The guest checks both, and refusals | Linux signs only programs whose maps are arrays of one value. No tool generates a signed program that loads the rest of an object. |
| Validation | Portable tests, in-memory reader, offline ELF binding, packet [`BPF_PROG_TEST_RUN`](packets.md#test-a-synthetic-frame) and disposable Linux guests | A synthetic frame tests one entry. The VM tests actual link lifetimes, hook ordering and delivery. Test each target kernel and workload. |

## Which compilers were tried

| Compiler | Result |
|---|---|
| Clang 23.1 | All C fixtures pass. |
| GCC 16.2 | The fixtures for hooks, maps and layouts pass. GCC has no arena variables and no jump tables. |
| `bpf-linker` 0.13 | All C fixtures passed in a manual run, compiled by `clang -emit-llvm` and with a `switch` in place of a `goto *`, whose [list of labels](objects.md#load-an-object-of-a-c-compiler) it puts where Linux cannot use it. |

## Which kernels were tried

The kernels are for x86-64 unless the table says otherwise.

| Kernel | Result |
|---|---|
| Fedora 7.3.8 and 7.3.11 | All pass. `override_return` did not run, as Fedora builds Linux without it. |
| Arch Linux 7.3.11 | All pass, `override_return` too. Programs in a network card and the IMA hashes did not run, as this kernel has no `netdevsim` and no IMA. |
| Fedora 7.3.11 for arm64 | All pass, in an emulator and not on a real processor. Linux has no `fentry_multi`, `fexit_multi` and `fsession_multi` there. `override_return` did not run, as with the other Fedora kernels. |
| Linux 7.3.11 for arm64, built with Fedora's settings and `CONFIG_BPF_KPROBE_OVERRIDE` | All pass in an emulator, `override_return` too. The functions of kernel modules did not run, as the program that changes addresses did not load on this build. |
| Fedora 7.3.11 for s390x, which is big-endian | All pass in an emulator, except for what the next table names. |
| Fedora 7.3.5 for riscv64 | All pass in an emulator, except for what the next table names. |
| Fedora 7.3.11 for ppc64le | All pass in an emulator, except for what the next table names. |
| Arch Linux 7.3.11 for LoongArch | All pass in an emulator, except for what the next table names. The IMA hashes did not run, as this kernel has no IMA. |
| Linux 7.3.11 for 32-bit ARM (`armv7`), MIPS64 (`mips64el`) and 32-bit PowerPC, built with Clang and with types (BTF) | Most pass in an emulator. [Small processors](#small-processors) lists the rest. |
| Fedora 7.4.0 | All pass, `override_return` and what 7.4 added too. |
| Fedora 7.4.0 for arm64 | All pass in an emulator, what 7.4 added too, except for programs on many functions through trampolines (`fentry_multi` and its kin). |
| Fedora 7.4.0 for ppc64le | All pass in an emulator, `override_return` and what 7.4 added too, except for what the next table names. Leaving nested calls does not work there. |
| Fedora 7.4.0 for s390x | All pass in an emulator, what 7.4 added too, except for what the next table names. Leaving nested calls does not work there. |
| Fedora 7.4.0-rc3 for riscv64 | All pass in an emulator, except for what the next table names. Jump tables work from this version on. Leaving nested calls does not work there. |
| Arch Linux 6.18.71, long-term | Most pass, with the same gaps. The others stop at the first part that is newer. |

Linux 7.3 cannot do everything on every processor. Its source says so, and the
guest saw it too, except for the rows about `Zacas`, `SCQ`, signed numbers and more
than five arguments. PowerPC means ppc64le here:

| Part | x86-64 | arm64 | riscv64 | s390x | PowerPC | LoongArch |
|---|---|---|---|---|---|---|
| `fentry_multi`, `fexit_multi`, `fsession_multi` | Yes | No | No | No | No | No |
| Arena pointers as arguments of `struct_ops` | Yes | Yes | No | No | No | No |
| Arenas | Yes | Yes | With `Zacas` | Yes | Yes | With `SCQ` |
| Atomic changes in an arena by a program | Yes | Yes | With `Zacas` | Yes | Yes | No |
| Signed numbers of 8 to 32 bits read from an arena | Yes | Yes | No | No | No | No |
| More than five arguments of a function | Yes | Yes | No | No | No | No |
| Jump tables | Yes | Yes | From 7.4 | No | Yes | No |
| `bpf_throw` | Yes | Yes | No | Yes | Yes | No |
| [Watched addresses](profiling.md#watch-an-address) | Yes | Yes | No | No | Yes, but not code | Not tested: QEMU has none |
| Calls in the text of `print_stack` | Yes | Yes | No | Yes | Yes | Yes |
| CPU schedulers below another one | Yes | Yes | No, by its source | No | No | No |

The loader reports what Linux says, usually error 524 (`ENOTSUPP`). Fedora's
kernel for s390x also has no HID, no wakeup sources and none of the drivers
of emulated cards, so these did not run there. `vmxnet3` is not in the one for
riscv64, and Linux has none for the pages of 64 KiB that Fedora uses on PowerPC.

Two faults of Linux showed up on riscv64. Version 7.3.5 refuses every CPU
scheduler with a `dispatch` function there, which 7.3.11 repairs in its source.
A program in a work queue that calls `copy_from_user` crashes the kernel on a
processor with pointer masking (`Smnpm` or `Ssnpm`), so the guest's processor
has none.

Some more differences matter when you move a program:

- **PowerPC, storage.** Linux 7.3 and 7.4 cannot allocate storage for threads,
  sockets, files and cgroups from a program there, and report `ENOMEM`. The
  guest starts Linux with `slab_debug=F`, which avoids it.
- **PowerPC, probes.** A kprobe on a function of exactly 16 bytes lands on the
  function behind it. This is a fault of Linux.
- **PowerPC and MIPS, system calls.** At `syscall_exit` a failure can look like a small
  positive result. [`syscall_result`](bindings.md#read-the-event) corrects it,
  except on 32-bit PowerPC.
- **Page size.** Fedora's kernel for PowerPC has pages of 64 KiB, and Arch's
  for LoongArch of 16 KiB. RSL makes
  a ring as large as one page if you ask for less, and `Ring::capacity` tells a
  program the result.
- **LoongArch, stacks.** A kernel stack that a program takes ends at the
  program, without the functions that led to it.

### Small processors

Linux does less on 32-bit ARM, MIPS64 and 32-bit PowerPC. No distribution's
kernel has types there, so the guest used kernels built for this test. It names
each part that it leaves out, for one of these reasons:

| Part | 32-bit ARM | MIPS64 | 32-bit PowerPC |
|---|---|---|---|
| Callbacks: timers, `for_each`, work queues | No | No | Yes, but wrong |
| A program that calls its own functions | Interpreted | Interpreted | Yes, but wrong |
| `fentry`, `fexit`, `fsession`, `fmod_ret`, `lsm`, `freplace` | No | No | No |
| `struct_ops` | No | No | No |
| `kprobe_multi` and its kin | No | No | No |
| `uprobe_multi`, `uretprobe_multi` | No | Yes | No |
| `uprobe_session` | No | No | No |
| Kernel functions (kfuncs), arenas, jump tables | No | No | No |
| Iterators | Yes | Yes | No |
| Stacks of processes | Without frame pointers only the first address | No | Yes |
| [Watched addresses](profiling.md#watch-an-address) | Yes, but not only writes, nor the kernel | No | Not tested: they never trigger in QEMU |

An interpreted program needs a kernel that was built with the interpreter. The
library marks a function inline where it can, but the compiler decides about
yours. Add `#[inline(always)]` to keep a program in one piece.

These are faults of Linux 7.3 on such processors, and RSL cannot repair them.
Two of them can stop the whole machine:

- **32-bit PowerPC, functions.** A callback, or a function that is not inlined,
  gets a wrong first argument. The callback of a timer stops the kernel.
- **32-bit PowerPC, copies.** A copy of 32 bits between two registers is lost if
  its next use has 64 bits, as an argument of a helper has, and the start of
  turning an `i32` into an `i64`. The program then uses what the register had
  before. The compiler decides where it copies.
- **32-bit PowerPC, `cpu` and `task`.** Both return garbage.
- **32-bit and big-endian, iterators.** Linux gives a program wrong addresses,
  and using one stops the kernel. RSL reads them in a way that Linux refuses, so
  loading fails with `EACCES`.
- **32-bit, arrays of maps.** A program finds only the map in the first place.
  A hash of maps works.
- **32-bit ARM, atomic changes.** `Slot::add` on 64 bits stops the kernel if the
  value is not at a multiple of 8. Values in prefix maps, in hashes that grow and
  in storages are only at a multiple of 4. Use 32 bits there.

And these are differences to know:

- **32-bit PowerPC, storage.** As with ppc64le, it needs `slab_debug=F`.
- **Members of kernel structures.** Use `KernelPtr`, `UserPtr` or
  `producer::Long` for one that is as wide as an address. `field!` then reads 4
  or 8 bytes, whichever the kernel has.
- **Processes of 32 bits.** Such a process cannot tell how wide the kernel's
  addresses are. Bind with `bind_for` and the kernel's types if a program has
  an iterator, a system call's arguments or a netfilter hook, and for `field!`
  and `kernel_has!`. Otherwise binding fails with `Target`.
- **Allocation on MIPS and PowerPC.** A map that takes memory on demand can
  report `OutOfMemory` once, and has it a moment later.
- **MIPS numbers.** `SOL_SOCKET` is `0xffff` there, and signals and errors have
  other numbers too. Use `libc` 0.2.192 or later, since earlier ones have a
  wrong `SOL_SOCKET` for MIPS64.
- **Short instructions.** Probes on Thumb, MIPS16 and microMIPS functions are
  refused with `probe::Error::Compact`. Compile the function without them. A
  stripped file for ARM does not tell which code is Thumb, so RSL cannot refuse a
  USDT probe there, and Linux would damage the process.
- **System calls with 32 bits.** An argument of 64 bits, such as the offset of
  `pread64`, takes two registers. `syscall_enter` gives a program one register
  for each parameter, so this one and all after it are wrong.
- **Iterators with 32 bits.** Linux leaves the upper half of each address in the
  context unset, unless it was built with `INIT_STACK_ALL_ZERO`, as the test's
  kernels were. Without that, a check for the last call can fail.

These parts stopped a test on 6.18:

| Part | Since Linux |
|---|---|
| Jump tables, rings that keep the newest events, views of a file | 6.19 |
| `fsession`, text that a program writes with its stack | 7.0 |
| Replaceable functions without a result, the loop of an `io_uring` | 7.1 |
| Hash maps that grow, the place of an entry in a list, the reason why a NUMA node was refused | 7.2 |
| Signatures of programs with maps | 7.3 |

What follows such a part in the same test has not run on 6.18.

Linux 7.4 added these:

| Part | Use |
|---|---|
| TCP functions for one cgroup | [`StructOps::attach_to`](kernel.md#choose-a-cgroup) |
| A call once no program reads an entry any more | [`RcuCallback`](maps.md#run-code-later) |
| A way out of nested calls | [`catch` and `unwind`](kernel.md#call-a-kernel-function) |
| Waiting for the text of a program | [`ProgramFd::follow`](loaded.md#read-what-a-program-wrote) |
| Keys for BPF programs alone | [`Keyring::Bpf`](signing.md#choose-a-keyring) |
| Security hooks for namespaces | `#[lsm(namespace_init)]`, `namespace_install`. Linux accepts `namespace_free`, but did not call it here, because no other security module keeps data for a namespace |

It also [changed the parameters](kernel.md#follow-a-changed-signature) of six
security hooks and replaced a function of congestion control.

## Audit a program before committing to a migration

1. **Build.** Identify the compiler output and byte order. Inventory every
   executable section, including unused entries. Try [offline binding](objects.md)
   on the whole object. Inspect all globals, explicit maps and data maps.
2. **Hook.** Record each ELF symbol, section family, intended target, context
   layout and return convention. Resolve kernel names and BTF IDs on each
   target. Decide whether a missing hook disables an optional metric or fails
   the application. Never substitute a different observation silently.
3. **Data.** Check helper availability and every map's kind, key and value
   widths, flags, access, capacity and sharing rules. Measure drops at each
   boundary. Validate the schema of reused pinned state.
4. **Lifetime.** Identify the owner of each descriptor, link and pin. Decide
   what happens if only some attachments succeed. Test restart, rollback
   and detachment with a known workload.
5. **Evidence.** Run the application's own workload on representative
   kernels. Compare counts, missed events, CPU and event volume with the
   existing implementation. A successful link or an unrelated microbenchmark
   cannot establish equivalent behavior.

Choose a Cargo feature for the dependency or platform boundary you need.
Check hook availability and target layout separately on each deployment.

[Guide](README.md) · [Feature selection](../README.md#choose-features) · [Full loader contracts](../DESIGN.md)
