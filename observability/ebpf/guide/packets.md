# 9. Follow a datagram

A program that counts system calls can return zero. Copy that return
value into a socket filter and the application stops receiving packets.
This chapter follows one UDP datagram through six hook types and checks
both the counters **and** the bytes delivered to the receiver.

## Run the example

Follow the [Rust and guest setup](../README.md#run-the-example). The
guest kernel also needs loopback, IPv4, IPv6, cgroup v2 with cgroup BPF,
generic XDP links, TCX in both directions and packet test runs with
context input. The suite reports unsupported hooks as failures.

```sh
uv run --no-project python observability/ebpf/guest.py --packets
```

QEMU boots with no network adapter. The [guest](../examples/guest/packets.rs)
brings up its own `lo`, joins a fresh cgroup and only then creates its
application sockets. The [producer](../examples/latency/kernel/src/bin/packets.rs)
uses one per-CPU counter per entry. It reads a length or interface index
and never exports packet contents. Nothing attaches to the host network.

Look for these lines, plus seven results for synthetic input.

```text
per-CPU values=[1, 2] total=3 reader_cpu=0
socket 127.0.0.1 attached=1 after_close=1
socket ::1 attached=1 after_close=1
loopback XDP, TCX chain and cgroup links attached=32 after_detach=32
RSL_EBPF_PASS
```

The [counter check](maps.md#read-a-counter) runs a synthetic frame once
on CPU 0 and twice on CPU 1. The reader has access to CPU 0 only. Two
readers then exercise different keys on the same handle concurrently.
The live network checks use separate maps.

A single datagram transmitted over loopback is both outgoing and
incoming. Two programs run on TCX ingress. Every one of the six
interface and cgroup counters must reach 32. The guest then drops the
links, sends one more datagram and checks all counters again. Every
receive must deliver the exact original payload, including after detach.

## Choose the observation point

Start with the narrowest scope that answers the question. A socket
filter belongs to one receiver. A cgroup hook follows the group a socket
belongs to. An interface hook can see traffic for many applications.
A packet can be processed outside the thread that sent it. A thread ID
check would miss traffic in this example. The isolated VM, private
cgroup and application-owned sockets establish its scope.

| Producer token | Exact ELF section | Host target | What `ctx.pass()` returns |
|---|---|---|---|
| `socket` | `socket` | `UdpFilter(local)` | `u32::MAX` accepts the whole datagram |
| `xdp` | `xdp` | `Hook::Xdp(index, mode)` | `2`, or `XDP_PASS` |
| `tcx_ingress` | `tcx/ingress` | `Hook::Tcx(index)` | `u32::MAX`, the bits of `TCX_NEXT` |
| `tcx_egress` | `tcx/egress` | `Hook::Tcx(index)` | `TCX_NEXT` |
| `cgroup_ingress` | `cgroup_skb/ingress` | `Hook::Cgroup(group.as_fd())` | `1` allows delivery |
| `cgroup_egress` | `cgroup_skb/egress` | `Hook::Cgroup(group.as_fd())` | `1` allows delivery without congestion marking |

More packet and socket hooks follow the same pattern: a verdict from the
context and one variant of `Hook`. The [network](../examples/latency/kernel/src/bin/network.rs)
and [cgroup](../examples/latency/kernel/src/bin/groups.rs) programs show each of them.

| Decide on | Attributes | Host target |
|---|---|---|
| A new connection or datagram without a matching socket | `sk_lookup` | `Hook::Namespace` |
| One socket of a group that shares a port | `sk_reuseport` | `ProgramFd::attach_socket` |
| Data that sockets send or receive | `sk_msg`, `sk_skb_verdict`, `sk_skb_stream_parser`, `sk_skb_stream_verdict` | `Hook::SocketMap`. Attach first, then add the sockets |
| Packets in the netfilter path | `netfilter` | `Hook::Netfilter` |
| Packets of a container's netkit device | `netkit_primary`, `netkit_peer` | `Hook::Netkit` |
| Calls such as `connect`, `bind` and `setsockopt` | `cgroup_connect4`, `cgroup_bind6`, `cgroup_setsockopt` and others | `Hook::Cgroup` |

On TCX, `TCX_PASS` ends the chain. `TCX_NEXT` lets the next observer
run. The [two ingress programs](../examples/latency/kernel/src/bin/packets.rs)
exercise exactly this distinction. See the [Linux return codes](https://github.com/torvalds/linux/blob/master/include/uapi/linux/bpf.h)
and the [TCX attachment description](https://docs.ebpf.io/linux/program-type/BPF_PROG_TYPE_SCHED_CLS/).

Mark the function with the [family's attribute](bindings.md#write-the-producer).
Its `Verdict` type has the same family, so `ctx.pass()` always returns the
right code. Use `Verdict::from_code` for any other result.

```text
#[tcx_ingress]
fn incoming(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    if ctx.packet_len() >= 8 {
        let _ = PACKETS.increment(2);
    }
    ctx.pass()
}
```

Socket filters, TCX and cgroup programs receive a socket buffer context.
`packet_len()` is the length **at this layer**. Header inclusion varies
by direction and hook. XDP has a distinct context. Use
`ingress_ifindex()` to identify the receiving interface. This example
serializes exchanges and uses separate slots for each hook. For a
different workload, review [concurrency and loss](maps.md) before
sharing slots between writers.

## Test a synthetic frame

Compile the host with `loader` or `ebpf-loader` on the facade. Use
`Image::parse`, `bind` and `load` as in [the first observer](first-program.md).
Use a fresh object for this test because **test runs change maps**.
The program can be verified before choosing a live interface or opening
a socket. No network device transmits this synthetic frame.

```rust,no_run
use rsl_ebpf::loader::Object;
use rsl_ebpf::program::ProgramError;

fn check_xdp(app: &mut Object, frame: &[u8]) -> Result<(), ProgramError> {
    let device = app.program_mut("device")
        .ok_or_else(|| ProgramError::Missing("device".into()))?;
    device.load()?;
    let mut output = [0u8; 2048];
    let result = device.fd()?.test_run(frame, &mut output)?;
    assert_eq!(result.return_value, 2);
    assert_eq!(result.data, frame);
    Ok(())
}
```

Supply an Ethernet frame of at least 14 bytes even if the hook normally
runs higher in the stack. The actual accepted sizes depend on the kernel,
program type and packet layout. The output borrows your scratch buffer.
For higher layers Linux may reconstruct a link-layer header. Check the
part of the packet your program promises to preserve.

[`BPF_PROG_TEST_RUN`](https://docs.kernel.org/bpf/bpf_prog_run.html)
runs once here, with a linear XDP context or a zeroed socket buffer
prefix. There are no live-frame flags. Supply nonempty output storage
large enough for the resulting packet. If Linux returns `ENOSPC`, a
counter may already have changed. RSL deliberately does not retry.
The test checks this by running the XDP entry once with adequate space,
then once with eight bytes of output. The counter ends at two.

## Attach to an application socket

`UdpFilter` creates an IPv4 or IPv6 socket, attaches the program before
binding the port and returns a normal `UdpSocket`. A bind failure
releases the socket and newly verified program. Existing sockets and
unrelated filters are untouched.

```rust,no_run
use std::net::{SocketAddr, UdpSocket};
use rsl_ebpf::{loader::Object, program::{ProgramError, UdpFilter}};

fn receiver(app: &mut Object, local: SocketAddr) -> Result<UdpSocket, ProgramError> {
    UdpFilter(local).install(app, "receive")
}
```

The socket retains the filter after the loading object closes. A cloned
descriptor keeps it alive. There is no separate link to pin. The guest
verifies both address families, including a failed bind to an occupied
port, a surviving clone and a fresh receiver on the released port.

## Attach to an interface or cgroup

The caller supplies a nonzero interface index from its current network
namespace and a descriptor for a cgroup v2 directory. Create sockets
after joining the intended group. Use generic XDP for this software
example. Driver mode requires device support and has no implicit fallback.

```rust,no_run
use std::fs::File;
use std::num::NonZeroU32;
use std::os::fd::AsFd;
use rsl_ebpf::loader::Object;
use rsl_ebpf::program::{Hook, Link, ProgramError, XdpMode};

fn observe(app: &mut Object, index: NonZeroU32, group: &File)
    -> Result<[Link; 3], ProgramError>
{
    Ok([
        Hook::Xdp(index, XdpMode::Generic).install(app, "device")?,
        Hook::Tcx(index).install(app, "incoming")?,
        Hook::Cgroup(group.as_fd()).install(app, "group_in")?,
    ])
}
```

Keep the array alive for the observation window. If a later install
fails, earlier unpinned links in the expression are dropped. Previously
verified programs can remain loaded in the object. Use a fresh object
for a new attempt, or explicitly unload those programs. If you already
called `load`, call `attach` on the verified program instead of
`install`. A second load fails with `ProgramError::Loaded`.

The [generated API](bindings.md) follows the same ownership rules.
For example, `Targets { device: (index, XdpMode::Generic), receive: local }`
gives `Links` in which `device` is a link and `receive` is a UDP socket.
The API does not set up a qdisc, replace an existing XDP attachment or
choose a network namespace. XDP fragment, device-map and CPU-map
sections are separate ABIs and are rejected.

## Check driver mode

Generic XDP runs in the networking stack. A driver attachment runs
earlier, in a receive path the device implements. To exercise that path
without a physical NIC, use the Linux [TAP driver](https://docs.kernel.org/networking/tuntap.html)
in a separate VM. QEMU still has no network adapter. Only guest PID 1
opens this virtual Ethernet device.

For a guest kernel with `CONFIG_TUN=y`, run the following.

```sh
uv run --no-project python observability/ebpf/guest.py --xdp-driver
```

With `CONFIG_TUN=m`, pass a trusted `tun.ko` or `tun.ko.xz` from the
**same build** as the guest kernel. On Fedora, for the running kernel's
installed files, use the following command. Change the directory when
testing another build.

```sh
modules="/usr/lib/modules/$(uname -r)"
uv run --no-project python observability/ebpf/guest.py --xdp-driver \
  --kernel "$modules/vmlinuz" --module "$modules/kernel/drivers/net/tun.ko.xz"
```

The runner copies the module into the initramfs, decompressing XZ input
first. Only the guest loads it, with normal kernel module checks. Supply
one kernel per invocation with `--module`. A modular driver must
have its other dependencies built in.

The [guest test](../examples/guest/packets.rs) creates `rsl0`, requests
`XdpMode::Driver`, closes the loading object and writes 32 synthetic
Ethernet frames to TAP. It drops the link and writes a final frame. Look
for `attached=32 after_detach=32 received=33`. The receive count comes
independently from the device's sysfs statistics. This checks the
[driver's XDP path](https://github.com/torvalds/linux/blob/v7.3/drivers/net/tun.c#L1626-L1665).
Physical NIC support and throughput still require a device-specific test.

## Measure the full path

```sh
uv run --no-project python observability/ebpf/guest.py --packet-bench --accel kvm
```

The first measurement compares two individual CPU lookups with one
[packed counter read](../benches/README.md#per-cpu-reads). A separate
timer compares the same loopback exchange with no observer and with all
seven entries active, alternating run order. It validates every payload
and checks each counter before reporting the paired differences. See
[the measurements](../benches/README.md#loopback-datagrams) for what
the timing includes.

[Previous · Generate bindings](bindings.md) · [Guide](README.md) · [Glossary](terms.md)
