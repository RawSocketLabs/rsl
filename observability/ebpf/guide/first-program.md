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

The last line should read `linked count and CALLS offline`. This proves
that compilation, embedding, linking and the expected event and map names
agree. A normal run stops before the first BPF syscall. Leave
`RSL_EBPF_GUEST` unset on the host. The runner supplies it in the VM.
The VM provides isolation. The variable only selects the live path.

If the generator writes the source but Cargo cannot finish the kernel
lockfile, fix the reported error and run the exact retry command it
prints. Your source files stay in place.

| File in the new project | Job |
|---|---|
| `kernel/src/main.rs` | [BPF program](../examples/latency/kernel/src/bin/count.rs) with one entry and a per-CPU counter |
| `kernel/Cargo.toml` | Independent workspace with zero RSL features, abort on panic, debug info and whole-program optimization |
| `kernel/Cargo.lock` | Generated before the first build because the kernel compiler uses `--locked` |
| `build.rs` | [Build script](../starter/build.rs) that writes the ELF into Cargo's `OUT_DIR` |
| `src/main.rs` | [Host](../starter/main.rs) that embeds the bytes, patches `OWNER`, installs the hook and checks the count |
| `Cargo.toml` | Host uses `loader` at runtime and `build` in build dependencies |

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
| `extern "C" fn count(_: *const u8) -> u32` | The entry receives a context pointer. Counting needs no payload, so the function never dereferences it. It returns zero for this tracing hook. |
| `#[unsafe(no_mangle)]` | Keep the exact symbol the host requests. Use distinct exported names within the object. |
| `#[unsafe(link_section = "tracepoint/syscalls/sys_enter_getpid")]` | Put the entry in the section for a formatted tracepoint. Choose the actual event again when attaching. |
| `static OWNER: u64 = 0` | Start disabled. Load the patched value on each invocation and compare it with `pid_tgid()`. |
| `static CALLS: Counters = Counters::new(1)` | Declare a map in the `maps` section. One slot per CPU is enough for a single total. |
| `static LICENSE` | Put a NUL-terminated license string in the `license` section. This example declares GPL. Use the license that applies to your program. |
| `#![no_std]` and `#![no_main]` | Use `core` and exported entries. The producer supplies its own panic handler. Keep panic paths unreachable. For example, prove an index is in range before indexing a slice. |

The update result is deliberately ignored in this tiny test. The host
already knows the exact expected count, so one missed increment fails the
run. A real observer typically has no such oracle. Add independent
[loss accounting](maps.md#know-what-could-be-missing) before trusting a total.

## Follow the call

1. The build script calls `build::kernel("kernel", "count", …)`. Cargo
   builds the BPF package separately. LLVM lowers its bitcode into an ELF
   object and `include_bytes!` embeds it in the host executable.
2. `OWNER` defaults to zero. The host binds its process and thread IDs
   into one `u64` before loading. The program reads that value with a
   volatile load so the compiler preserves the runtime check. This assumes
   the initial PID namespace used by the guest.
3. `Image::bind` links the object in memory. `plan.load()` creates maps
   in Linux. `take::<PerCpuCounters>` checks the layout of `CALLS`.
4. `Hook::TracePoint` names `syscalls/sys_enter_getpid`. Installing the
   symbol `count` verifies the program, attaches it, and returns a link.
   Keep the link in a named variable through the workload.
5. Each matching call increments slot zero on the current CPU. The host
   sums the per-CPU values, drops the unpinned link and checks the total
   again after one more call. Other threads cannot contribute.

## Run the live test

Install `qemu-system-x86_64` and use a readable Linux kernel with the
[guest prerequisites](../README.md#run-the-example), including support
for `BPF_F_CPU`. KVM is optional. The runner can emulate the CPUs with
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
- Change the host's event to `sys_exit_getpid` and keep the symbol
  `count`. The program ignores the event payload, so the return event
  works too. Update the section suffix to keep it descriptive. The
  [hook guide](hooks.md) explains why the explicit target wins.
- Change the host's map name to `CALLZ` in the inventory check. Run
  `cargo run` again. The offline check should fail before any attachment.
  Restore the original map name.

Lint both workspaces independently. The host's Clippy driver belongs
to the stable toolchain. The producer needs the matching nightly driver.

```sh
cargo clippy --manifest-path "$APP/Cargo.toml" --locked --all-targets -- -D warnings
cargo +nightly-2026-06-17 clippy --manifest-path "$APP/kernel/Cargo.toml" \
  --locked --release -Z build-std=core --target bpfel-unknown-none -- -D warnings
```

[Previous · Replay](README.md) · [Next · Choose a hook](hooks.md) · [Glossary](terms.md)
