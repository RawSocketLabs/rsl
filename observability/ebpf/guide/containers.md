# Load in a container

Being root in a container with its own user namespace does not allow BPF.
Linux asks for capabilities of the host, and giving those away gives away
everything. Since Linux 6.9, the host can permit exactly what one container
needs. The container gets that permission as a token.

## Use a token

```rust,no_run
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{Object, Token};

fn load(bytes: &[u8]) -> Result<Object, Box<dyn std::error::Error>> {
    let token = Token::create("/sys/fs/bpf")?;
    let mut plan = Image::parse(bytes)?.bind(&Globals::default())?;
    Ok(plan.token(token).load()?)
}
```

That is the only difference. The token goes along when the loader creates
maps, loads types and verifies programs, also after `load` returned. Links
remember it from their program.

The process needs the capabilities themselves in its own namespace: `CAP_BPF`,
and for most programs `CAP_PERFMON` or `CAP_NET_ADMIN`. The namespace also
decides where a program can attach: XDP needs an interface that belongs to the
container.

`Token::permissions` tells what the host allows:

```rust,no_run
use rsl_ebpf::loader::Token;
use rsl_ebpf::uapi::{AttachType, ProgramType};

fn can_use_xdp(token: &Token) -> std::io::Result<bool> {
    Ok(token.permissions()?.program(ProgramType::Xdp, AttachType::Xdp))
}
```

Linux does not report a use that the token lacks as such. It ignores the
token, and the call fails as it would without one, with `PermissionDenied`.

## Permit it on the host

The permission is part of a BPF file system that belongs to the user namespace
of the container. The container opens it, the host sets the options and creates
it, and the container mounts it.

| Mount option | Permits | Example |
| --- | --- | --- |
| `delegate_cmds` | commands of the system call | `map_create:prog_load:btf_load:btf_get_fd_by_id` |
| `delegate_maps` | kinds of map | `array:hash:percpu_array` |
| `delegate_progs` | kinds of program | `xdp` |
| `delegate_attachs` | places | `xdp`, or `any` |

`delegate_cmds` in this example is all that the loader uses a token for. The
last command is needed only to call [functions of modules](#call-functions-of-modules),
or to reuse a pinned map that is a `TaskStorage` or holds timers, locks, lists
or pointers. For both, the process also needs `CAP_SYS_ADMIN` in its own
namespace.

A program for a kind without a place of its own, such as a kprobe, needs the
place with the number 0, `cgroup_inet_ingress`. For a function of
`#[struct_ops]`, the number is its position in the structure, so use `any`.

systemd 258 can make this file system for a service that has a user namespace,
see `PrivateUsers=`, with `PrivateBPF=yes` and the settings `BPFDelegateCommands=`, `BPFDelegateMaps=`, `BPFDelegatePrograms=` and
`BPFDelegateAttachments=`. See `systemd.exec(5)`. The tests here do not cover it.

## Call functions of modules

Only the host can find the types of a [kernel module](kernel.md) by name. It
passes their number to the container, for example in an environment variable:

```rust,no_run
use std::num::NonZeroU32;
use rsl_ebpf::loader::{ModuleTypes, Token};

fn on_the_host() -> std::io::Result<NonZeroU32> {
    Ok(ModuleTypes::open("nf_conntrack")?.id())
}

fn in_the_container(number: NonZeroU32, token: &Token) -> std::io::Result<ModuleTypes> {
    ModuleTypes::open_by_id(number, token)
}
```

This needs Linux 6.15. The number changes when the module is loaded again.

## What stays with the host

Some calls do not take a token and need capabilities of the host:

- Hooks that open a perf event: `KProbe`, `KProbeAt`, `UProbe`, `Usdt`,
  `TracePoint` and `PerfEvent`, and the events of a `PerfArray`. A token loads
  such a program and then attaching fails. For kernel functions, use `KProbes`
  with `#[kprobe_multi]`, which makes a link.
- Listing programs, maps, links and types, and opening the first three by their
  ID, so [`rsl_ebpf::inspect`](loaded.md) and `ModuleTypes::open`.
- `Hook::BpfFunction`, which observes or replaces a function of a loaded
  program. This loader opens that program by its ID.

## Try it

```console
uv run --no-project python observability/ebpf/guest.py --tokens
```

The [guest](../examples/guest/tokens.rs) plays both roles. A process in new
user, mount and network namespaces is first refused, then counts packets with
XDP, probes a kernel function, sets the congestion control of TCP, calls
functions of kernel modules, runs jump tables and uses pinned maps again. A single `KProbe` is refused. A kind of
program that the host left out stays refused.
