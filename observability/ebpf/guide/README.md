# Learn eBPF with Rust

An observer has two jobs. A small **BPF program** runs when a chosen
event occurs in Linux. A **host application** decides where to attach it
and what to do with its results. Here you will build both in Rust, follow
one event through the system, and check what happens after detachment.

Run commands from a checkout of [RSL](https://github.com/RawSocketLabs/rsl),
at the repository root. Start with stable Rust on Linux. Only the later
steps need a BPF compiler or a virtual machine.

| Start here | What you will be able to check |
|---|---|
| [1. Replay a record](#1-replay-a-record) | Recover a failed write on your own machine without loading a program |
| [2. Build your first observer](first-program.md) | Generate a separate Cargo project, embed a Rust object and count five calls in a VM |
| [3. Choose a hook](hooks.md) | Run seven Rust programs against the same event and prove each one detaches |
| [4. Choose what to store](maps.md) | Move from counts to latency samples and detect incomplete results |
| [5. Inspect and port an object](objects.md) | Check ELF, BTF and the target kernel before allocating resources |
| [6. Observe your own application](userspace.md) | Count function entries, returns and two USDT sites, then check rollback and thread filtering |
| [7. Profile a CPU workload](profiling.md) | Sample a thread, read weighted stacks and attribute frames to your executable |
| [8. Generate typed bindings](bindings.md) | Turn an object into a checked Rust API and resolve typed fields on a different target |
| [9. Follow a datagram](packets.md) | Test a synthetic frame and count live delivery through socket, XDP, TCX and cgroup hooks |
| [10. Use the kernel's own code and data](kernel.md) | Read a structure by its member names, call a kernel function, hand functions to the kernel and support kernels that lack it |
| [11. See what is loaded](loaded.md) | List programs and where they attach, read what they wrote and measure what they cost |
| [12. Load in a container](containers.md) | Use the parts of BPF that the host permits to a user namespace |
| [13. Sign a program](signing.md) | Let the kernel check who made a program, and keep a map for one program |

Keep the [glossary](terms.md) open as you go. If you already use eBPF,
start with [toolkit coverage](coverage.md), the [Cargo features](../README.md#choose-features)
or the [loader contracts](../DESIGN.md).

## 1. Replay a record

Suppose the kernel measured a call that took 125 nanoseconds. The result
is waiting in a ring buffer. Your application reads it and tries to store
it, but the first write fails. Can you try again?

```sh
cargo run --locked -p rsl-ebpf --features linux --example replay
```

On Linux with memory file sealing support the example prints

```text
received 125 ns, replayed 125 ns
```

The [complete example](../examples/replay.rs) connects a synthetic
producer to the same reader that you use with a kernel ring. It runs
without root access, kernel BTF, nightly Rust or QEMU.

Follow the two cursors. `position()` is where the next read begins.
`published()` is how far the producer may reclaim space. Both start at
zero. An 8-byte duration plus an 8-byte header occupies 16 bytes.

```rust
use rsl_ebpf::testing;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (mut writer, mut reader) = testing::ring(64 * 1024)?;
    writer.push(&125_u64.to_ne_bytes())?;

    let event = reader.read()?.ok_or("empty ring")?;
    assert_eq!(u64::from_ne_bytes(event.data().try_into()?), 125);
    event.consume();
    assert_eq!((reader.position(), reader.published()), (16, 0));

    reader.rewind();
    assert_eq!(reader.position(), 0);
    let retry = reader.read()?.ok_or("missing replay")?;
    assert_eq!(retry.data(), 125_u64.to_ne_bytes());
    retry.consume();

    reader.publish();
    reader.rewind();
    assert_eq!(reader.published(), 16);
    assert!(reader.read()?.is_none());
    Ok(())
}
```

Try moving `publish()` before the first `rewind()`. The producer now owns
that space. The reader has no record left to retry. If an operation changes
your application's state before it fails, roll back that state too or make
the operation safe to repeat.

An in-memory test can prove your consumer logic. To check whether the
kernel accepts your code and whether you chose the right event, continue
to [your first observer](first-program.md).

## Find the right test

| I changed… | Run from the repository root |
|---|---|
| Event decoding or recovery | `cargo test --locked -p rsl-ebpf --features linux --test replay` |
| Section names, BTF handling or relocations | `cargo test --locked -p rsl-ebpf --features elf --test link` |
| The example kernel programs | `uv run --no-project python observability/ebpf/guest.py --check` |
| A tracing target | `uv run --no-project python observability/ebpf/guest.py --hooks` |
| Application probes or USDT | `uv run --no-project python observability/ebpf/guest.py --userspace` |
| Profiling | `uv run --no-project python observability/ebpf/guest.py --profile` and optionally [hardware events](profiling.md#try-hardware-counters) |
| A packet hook | `uv run --no-project python observability/ebpf/guest.py --packets` |
| A function, security or iterator hook | `uv run --no-project python observability/ebpf/guest.py --functions` |
| A cgroup hook | `uv run --no-project python observability/ebpf/guest.py --groups` |
| A socket, netfilter or netkit hook | `uv run --no-project python observability/ebpf/guest.py --network` |
| Kernel functions and structures | `uv run --no-project python observability/ebpf/guest.py --kernel-api` |
| Congestion control, CPU schedulers and other `struct_ops` | `uv run --no-project python observability/ebpf/guest.py --struct-ops` |
| Timers, queued work and locks in maps | `uv run --no-project python observability/ebpf/guest.py --timers` |
| Objects, lists, trees and pointers in maps | `uv run --no-project python observability/ebpf/guest.py --objects` |
| Packets, events and files of any size, and encryption | `uv run --no-project python observability/ebpf/guest.py --dynptrs` |
| An object from C, with an arena and jump tables | `uv run --no-project python observability/ebpf/guest.py --clang` |
| Lists in memory that programs and the host share | `uv run --no-project python observability/ebpf/guest.py --arenas` |
| What is loaded, where it runs and what it wrote | `uv run --no-project python observability/ebpf/guest.py --inspect` |
| Loading in a container with a token | `uv run --no-project python observability/ebpf/guest.py --tokens` |
| The instruction set or a long `match` | `uv run --no-project python observability/ebpf/guest.py --jumps` |
| The newest events of a ring that is overwritten | `uv run --no-project python observability/ebpf/guest.py --recent` |
| Classic traffic control and programs on routes | `uv run --no-project python observability/ebpf/guest.py --netlink` |
| Test runs with settings, and live frames | `uv run --no-project python observability/ebpf/guest.py --test-runs` |
| Signed programs, and maps for one program | `uv run --no-project python observability/ebpf/guest.py --signing` |
| The keyring `.bpf`, on Linux 7.4 | `uv run --no-project python observability/ebpf/guest.py --signing --bpf-keyring` |
| What Linux 7.4 added | `uv run --no-project python observability/ebpf/guest.py --latest` |
| Each kind of iterator, few permissions, or a packet into another network | `uv run --no-project python observability/ebpf/guest.py --walks` |
| Watched addresses or page faults | `uv run --no-project python observability/ebpf/guest.py --watches` |
| Helpers without a safe version, through `producer::raw` | `uv run --no-project python observability/ebpf/guest.py --raw` |
| Kernel functions without a safe version | `uv run --no-project python observability/ebpf/guest.py --kfuncs` |
| Kernel functions for memory, cgroups, sockets and keys | `uv run --no-project python observability/ebpf/guest.py --resources` |
| Kernel functions for CPU schedulers | `uv run --no-project python observability/ebpf/guest.py --schedulers` |
| Kernel functions that only certain hooks may call | `uv run --no-project python observability/ebpf/guest.py --attached` |
| Kernel functions for packet queues, TCP, io_uring and input devices | `uv run --no-project python observability/ebpf/guest.py --extensions` |
| Functions of kernel modules, for connections, tunnels and TCP | `uv run --no-project python observability/ebpf/guest.py --module-functions` |
| Programs and maps in a network card | `uv run --no-project python observability/ebpf/guest.py --offload` |
| Driver-mode XDP | `uv run --no-project python observability/ebpf/guest.py --drivers`, or [the TAP test](packets.md#check-driver-mode) |
| Event accounting | `uv run --no-project python observability/ebpf/guest.py --observer-only` |
| Verifier, loading, pinning or restart behavior | [Full guest tests](../README.md#linux-integration-tests) |
| Work per event | [Host and guest benchmarks](../benches/README.md) |

The crate's [verification instructions](../README.md#verification) cover
formatting, feature combinations and the runner itself. Use
`cargo doc --locked -p rsl-ebpf --all-features --no-deps --open` for
the local API reference.
