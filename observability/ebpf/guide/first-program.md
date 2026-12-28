# 2. Build your first observer

Count five explicit `getpid` system calls from a single thread. A sixth
call runs after the program detaches. If it changes the total, the example
fails. This one counter is enough to test the entire application.

## Set up the two compilers

Use x86-64 Linux with stable Rust, `rustup` and `uv`. Install LLVM
with a BPF backend. The host runs ordinary stable Rust. Only the
producer needs the pinned nightly and `rust-src` to build `core`.

```sh
rustup toolchain install nightly-2026-06-17 --profile minimal --component rust-src,clippy
llc --version
```

Look for `bpfel` among the targets. Set `RSL_BPF_LLC` if your executable
has a version suffix. The tested combination is the nightly's LLVM 22.1.7
and LLVM 23.1.8 for `llc`. The loader needs no LLVM at runtime.

## Generate and inspect

From the RSL repository root choose a **new** directory. The generator
refuses existing paths. Keep this shell for the commands below.

```sh
APP="$HOME/my-observer"
uv run --no-project python observability/ebpf/new.py "$APP"
cargo run --manifest-path "$APP/Cargo.toml"
```

The last line should read `linked count and CALLS offline`. The compiler
has checked the host's calls to the generated `Observer`. The host has linked the embedded object. A normal run stops
before the first BPF syscall. Leave
`RSL_EBPF_GUEST` unset on the host. The runner supplies it in the VM.
The VM provides isolation. The variable only selects the live path.

| File in the new project | Job |
|---|---|
| `kernel/src/main.rs` | [BPF program](../examples/latency/kernel/src/bin/count.rs) with one entry and a per-CPU counter |
| `kernel/Cargo.toml` | Independent workspace with zero RSL features, abort on panic, debug info and whole-program optimization |
| `kernel/Cargo.lock` | The toolkit's tested versions, written up front because the kernel build uses `--locked` |
| `build.rs` | [Build script](../starter/build.rs) that writes the object `count` and [Rust bindings](bindings.md) `count.rs` into Cargo's `OUT_DIR` |
| `src/main.rs` | [Host](../starter/main.rs) that includes the bindings, sets `OWNER`, attaches the program and checks the count |
| `Cargo.toml` | Host uses `loader` at runtime and `build` plus `bindings` in build dependencies |

Both packages point at the local toolkit by absolute path. Keep the checkout
while developing. To move the app elsewhere, replace all three `path` entries
with the same [Git source and revision](../README.md#build-an-application),
preserve the distinct features, then run `cargo generate-lockfile` in each
workspace. Commit both lockfiles. The project name in the manifest is
`observer` regardless of the directory name.

## Read the kernel program

Open [the counter](../examples/latency/kernel/src/bin/count.rs). Start at
`count` and work upwards. There is no event loop. The kernel calls this
function once per matching tracepoint event.

| Rust source | Why it is there |
|---|---|
| `#[syscall_enter(getpid)] fn count()` | Export `count` as a program for the tracepoint of that system call. The attribute adds the section and the entry ABI. Counting ignores the event, so the function takes no argument. |
| `#[global] static OWNER: ThreadFilter = ThreadFilter::disabled()` | Start disabled. `is_current()` compares the configured process and thread with the caller on every event. |
| `#[map] static CALLS: Counters = Counters::new(1)` | Declare a map for the loader to create. One slot per CPU is enough for a single total. |
| `object!(license: "GPL")` | Record the license, which decides the helpers that Linux allows, and supply the panic handler. Use the license that applies to your program. |
| `#![no_std]` and `#![no_main]` | Use `core` and exported entries. Keep panic paths unreachable. For example, prove an index is in range before indexing a slice. |

The update result is deliberately ignored in this tiny test. The host
already knows the exact expected count, so one missed increment fails the
run. A real observer typically has no such oracle. Add independent
[loss accounting](maps.md#know-what-could-be-missing) before trusting a total.

## Follow the call

1. The build script calls `build::kernel("kernel", "count", …)`. Cargo
   builds the BPF package separately. LLVM lowers its bitcode into an ELF
   object. `build::bindings` writes `Observer` and `include_bytes!`
   embeds the same object in the host executable.
2. `OWNER` defaults to zero. `Config { owner }` sets it to the process and
   thread IDs, packed into one `u64`, before loading. The program reads that value with a
   volatile load so the compiler preserves the runtime check. This assumes
   the initial PID namespace used by the guest.
3. `Observer::prepare` links the object in memory. `Observer::load` creates
   maps in Linux and checks their layouts. `app.calls` is `PerCpuCounters`.
4. `app.attach()` verifies `count` and attaches it to the event named in
   its attribute. Keep the returned `Links` in a named variable through
   the workload.
5. Each matching call increments slot zero on the current CPU. The host
   sums the per-CPU values, drops the links and checks the total
   again after one more call. Other threads cannot contribute.

## Run the live test

Install `qemu-system-x86_64` and use a readable Linux kernel with the
[guest prerequisites](../README.md#run-the-example). The
[counter reader](maps.md#read-a-counter) supports kernels with and
without `BPF_F_CPU`. KVM is optional. The runner can emulate the CPUs with
`--accel tcg`. You need no BPF privileges on the host.

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --manifest-path "$APP/Cargo.toml" --locked --release \
  --target x86_64-unknown-linux-musl --target-dir "$APP/target"
uv run --no-project python observability/ebpf/guest.py \
  --test "$APP/target/x86_64-unknown-linux-musl/release/observer"
```

The static binary contains its own BPF program. The runner puts it into
a temporary initramfs and boots without a network adapter, shared folder
or disk. For a different guest kernel add `--kernel PATH` to the last
command. Only run trusted inputs.

```text
observed 5 calls, detached
RSL_EBPF_PASS
```

Look for **both** lines and a successful runner exit. The first is your
application's result. The second says that the guest harness completed.

## Make one change at a time

- Change `EXPECTED` to 17 in the host. Repeat the build and live test.
  The total must now be 17. The kernel code has no hard-coded event count.
- Change `syscall_enter` to `syscall_exit` in the producer, both in the `use`
  line and above `count`. The program ignores the event payload, so the
  return event works too. The host needs no change. The
  [hook guide](hooks.md) compares the two.
- Misspell `getpid` and run `cargo check`. The error suggests the right name.
- Import `tracepoint`, write `#[tracepoint]` without a name and run
  `cargo check`. Now `attach` wants `Targets { count: ("syscalls", "sys_enter_getpid") }`,
  which suits an event chosen at runtime. Restore the original attribute.
- Change `app.calls` to `app.callz` and run `cargo check`. Rust reports
  the missing field before any attachment. Restore the original name.

Lint both workspaces independently. The host's Clippy driver belongs
to the stable toolchain. The producer needs the matching nightly driver.

```sh
cargo clippy --manifest-path "$APP/Cargo.toml" --locked --all-targets -- -D warnings
cargo +nightly-2026-06-17 clippy --manifest-path "$APP/kernel/Cargo.toml" \
  --locked --release -Z build-std=core --target bpfel-unknown-none -- -D warnings
```

## Use newer instructions

LLVM uses instructions that every kernel since Linux 5.12 knows. If all your
targets are newer, ask for more in the build script:

```rust,no_run
use rsl_ebpf::build::{Cpu, kernel_for};

fn main() -> std::io::Result<()> {
    kernel_for(Cpu::V4, "kernel", "count", "nightly-2026-06-17")?;
    Ok(())
}
```

| With `Cpu::V4` you can write | Needs |
|---|---|
| `a / b` and `a % b` for signed numbers | Linux 6.6 |
| `load(Ordering::Acquire)` and `store(…, Ordering::Release)` for an atomic | Linux 6.15 |
| A `match` with many cases that jumps directly to the right one | Linux 6.19 |

You do not ask for the last one. LLVM makes such a jump table from about
13 cases, so a long `match` alone can raise the oldest kernel that
accepts the program. `jump_tables()` of a bound program in
`Prepared::programs` shows the tables. The loader creates the map that
Linux wants for each.

[Previous · Replay](README.md) · [Next · Choose a hook](hooks.md) · [Glossary](terms.md)
