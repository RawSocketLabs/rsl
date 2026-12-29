# See what is loaded

A program that loads can still sit at the wrong place, run behind another one
or cost more than you expected. [`rsl_ebpf::inspect`](../src/inspect.rs) asks
Linux about it. It works for the programs of any application, not only yours.

## Read what a program wrote

A program has two texts of its own, one for ordinary output and one for errors.
Write to them with `output!`. Unlike `print!`, the lines do not mix with those
of other programs, and Linux itself adds to the second text when it stops a
program that ran too long.

```text
use rsl_ebpf::Stream;
use rsl_ebpf::producer::{output, print_stack};

#[tcx_ingress]
fn ports(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    let Ok(port) = ctx.load::<u16>(36) else {
        output!(Stream::Errors, "a frame of %d bytes\n", ctx.packet_len());
        print_stack(Stream::Errors);
        return ctx.pass();
    };
    output!(Stream::Output, "port %d\n", u16::from_be(port));
    ctx.pass()
}
```

The host reads them like a file:

```rust,no_run
use std::io::Read;

use rsl_ebpf::Stream;
use rsl_ebpf::program::ProgramFd;

fn show(program: &ProgramFd) -> std::io::Result<()> {
    let mut text = Vec::new();
    program.output(Stream::Errors).read_to_end(&mut text)?;
    println!("{}", String::from_utf8_lossy(&text));
    Ok(())
}
```

Linux quotes the source in such a stack, as it does in the log of a program that
the verifier refuses:

```text
bpf_prog_8e50a459f474dbb9_ports+0x104/0x184
  unsafe { bpf_stream_print_stack(stream as i32) }; @ print.rs:298
```

A function that the compiler made a part of another one appears with its own
file and line, like `print_stack` here. The lines come from the debug
information of the object, which includes paths of the machine that built it.

`output` ends at the text that is there. To wait for the next line, use
`follow`, from Linux 7.4:

```rust,no_run
use std::io::{BufRead, BufReader};

use rsl_ebpf::Stream;
use rsl_ebpf::program::ProgramFd;

fn watch(program: &ProgramFd) -> std::io::Result<()> {
    for line in BufReader::new(program.follow(Stream::Errors)?).lines() {
        eprintln!("{}", line?);
    }
    Ok(())
}
```

`follow_nonblocking` gives the same file for `epoll` or an async runtime.

Reading takes the text away. Linux keeps up to 100,000 bytes for each of the
two and drops what a program writes beyond that, so read while it runs. The
text needs Linux 7.0 and a loader with `CAP_PERFMON`. For an older kernel use
`print!`, and for data that a program of yours reads use a
[ring](maps.md#find-the-right-map).

## List the programs of a system

```rust,no_run
use rsl_ebpf::inspect;

fn main() -> std::io::Result<()> {
    for program in inspect::programs() {
        let info = program?.info()?;
        println!("{:>6} {:<16} {:?} maps {:?}", info.id, info.name, info.kind, info.maps);
    }
    for link in inspect::links() {
        let info = link?.info()?;
        println!("{:>6} program {:?} at {:?}", info.id, info.program, info.attachment);
    }
    Ok(())
}
```

This needs `CAP_SYS_ADMIN`. `inspect::maps()` does the same for maps. Names are
cut to 15 bytes by Linux, so tell objects apart by their ID.

`ProgramFd::lines` gives the source of a loaded program: for each group of
instructions the file, the line, the column, the text and the address of the
native code. It is empty for a program that was loaded without debug
information.

`ProgramFd::functions` lists the functions of a program with their names,
addresses and sizes. With both, a profiler can name an address in a stack. Linux
hides addresses from a process without `CAP_SYSLOG`, depending on
`/proc/sys/kernel/kptr_restrict`. They are `None` then.

`MapData::info` tells what the layout in `MapData::spec` does not, such as the
types of a map. To look into the map of another application, open it with
`inspect::map_read_only`, so that a mistake cannot change it. For a pin there are
`loader::pinned_map_read_only` and `loader::pinned_map_write_only`.

`inspect::attached_structures` does the same for
[structures of a cgroup](kernel.md#choose-a-cgroup).

`info.attachment` says where a link attaches: the function, the tracepoint, the
interface, the cgroup. It is `Attachment::Unknown` for a place newer than this
crate.

## Find who else is at a hook

`inspect::attached` lists the programs at one interface, cgroup, network
namespace or socket map. For an interface this is the order in which they run.
For a cgroup, `inspect::effective` gives that order and adds the programs of its
parents.

```rust,no_run
use std::num::NonZeroU32;

use rsl_ebpf::inspect::{self, At};
use rsl_ebpf::uapi::AttachType;

fn chain(interface: NonZeroU32) -> std::io::Result<()> {
    let chain = inspect::attached(At::Interface(interface), AttachType::TcxIngress)?;
    for at in &chain.programs {
        println!("program {} by link {:?}", at.program, at.link);
    }
    Ok(())
}
```

Pass the number in `chain.revision` to `AttachOptions::revision` when you attach next to one of them.
Linux then refuses if somebody changed the chain in the meantime.

## Measure what a program costs

Linux counts runs and their time only while somebody asks for it, since the
count itself takes time on each run.

```rust,no_run
use std::time::Duration;

use rsl_ebpf::inspect;
use rsl_ebpf::program::ProgramFd;

fn cost(program: &ProgramFd) -> std::io::Result<()> {
    let _measurement = inspect::measure_runtime()?;
    let before = program.stats()?;
    std::thread::sleep(Duration::from_secs(1));
    let after = program.stats()?;
    println!("{} runs", after.runs - before.runs);
    println!("{:?}", after.runtime - before.runtime);
    Ok(())
}
```

The measurement covers every program of the system and ends when
`_measurement` is dropped.

## Try it

```console
uv run --no-project python observability/ebpf/guest.py --inspect
```

The [guest](../examples/guest/inspect.rs) attaches programs to most kinds
of place, asks Linux about them and compares the answers.
