//! Use every safe helper function once. A program notes zero when all of its
//! checks passed, and otherwise the line of the first one that failed with
//! the error above it.

#![no_std]
#![no_main]

use core::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use core::ops::ControlFlow;

use rsl_ebpf::producer::context::{
    CgroupDevice, CgroupEgress, CgroupSock, CgroupSockAddr, CgroupSockOpt, CgroupSysctl, Checksum,
    Classifier, Context, Covered, Direction, FEntry, FExit, Iterator, KProbe, Layer, LsmCgroup,
    PerfEvent, RouteQuery, RouteTransmit, SockOps, SocketSend, Syscall, TcxEgress, TcxIngress,
    Verdict, Xdp,
};
use rsl_ebpf::producer::{
    KernelPtr, UserPtr, boot_ns, cgroup_ancestor_id, cgroup_connect4, cgroup_connect6, cgroup_dev,
    cgroup_egress, cgroup_id, cgroup_setsockopt, cgroup_sock_create, cgroup_sysctl, coarse_ns,
    command, cpu, fentry, fexit, gid, iter, jiffies, kprobe, lsm_cgroup, lwt_xmit, monotonic_ns,
    perf_event, pid_tgid, random, repeat, signal, signal_thread, sk_msg, sockops, syscall,
    syscall_enter, tai_ns, task, tc, tcx_egress, tcx_ingress, uid, xdp,
};
use rsl_ebpf::{Text, print, seq_print};

#[path = "../notes.rs"]
mod notes;

use notes::note;

rsl_ebpf::object!(license: "GPL");

/// The first failure of a program.
type Checked = Result<(), u64>;

/// Get the value of an option. Comparing the whole option instead lets LLVM
/// read the missing value, which the verifier refuses.
macro_rules! some {
    ($option:expr) => {
        match $option {
            Some(value) => value,
            None => return Err(line!().into()),
        }
    };
}

macro_rules! check {
    ($condition:expr) => {
        if !$condition {
            return Err(line!().into());
        }
    };
}

/// Get the value of a helper's result.
macro_rules! good {
    ($result:expr) => {
        match $result {
            Ok(value) => value,
            Err(code) => return Err(u64::from(line!()) | code.cast_unsigned() << 32),
        }
    };
}

fn done(slot: u32, checked: Checked) {
    note(slot, checked.err().unwrap_or(0));
}

const LOOPBACK: u32 = 1;
const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;
const LOCAL6: Ipv6Addr = Ipv6Addr::LOCALHOST;

#[syscall]
fn loops() {
    done(0, count());
}

#[inline(always)]
fn count() -> Checked {
    let mut sum = 0u64;
    let turns = good!(repeat(5000, |index| {
        sum += u64::from(index);
        if index == 3999 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }));
    check!(turns == 4000);
    check!(sum == 3999 * 4000 / 2);
    check!(repeat(7, |_| ControlFlow::Continue(())) == Ok(7));
    check!(repeat(1 << 24, |_| ControlFlow::Continue(())).is_err());
    Ok(())
}

/// Facts that the host knows, and where a word and a text of it are.
#[syscall]
fn facts(ctx: Context<Syscall>) {
    done(1, compare(&ctx));
}

#[inline(always)]
fn compare(ctx: &Context<Syscall>) -> Checked {
    let [thread, group, cgroup, word, text] = ctx.input::<[u64; 5]>();
    check!(pid_tgid() == thread);
    check!(uid() == 0);
    check!(u64::from(gid()) == group);
    check!(command().is(c"init"));
    check!(cgroup_id() == cgroup);
    check!(some!(cgroup_ancestor_id(0)) == cgroup);
    check!(cgroup_ancestor_id(50).is_none());
    check!(cpu() < 2);
    check!(random() != random());
    check!(task::<u8>().address() >> 56 == 0xff);
    let now = monotonic_ns();
    check!(boot_ns() >= now && boot_ns() - now < 1_000_000_000);

    // This clock counts from 1970, and the others from the start.
    check!(tai_ns() > 1_000_000_000_000_000_000);
    check!(jiffies() != 0);

    let word = UserPtr::<u64>::from_address(word);
    check!(good!(word.read_waiting()) == 41);

    // SAFETY: The host reserved this word for the answer.
    good!(unsafe { word.write(&42) });
    let text = UserPtr::<u8>::from_address(text);
    let number: Text<8> = good!(text.read_text());
    check!(good!(number.to_i64()) == -12);
    check!(number.to_u64().is_err());
    let positive = UserPtr::<u8>::from_address(text.address() + 1);
    check!(good!(good!(positive.read_text::<8>()).to_u64()) == 12);
    print!("rsl %s has %d of %lld%%", number, -7i32, 1u64 << 40);
    print!("rsl plain");
    Ok(())
}

/// Linux sends no signal to the first process, only to its child.
#[syscall_enter(getpid)]
fn signals() {
    if command().is(c"init") {
        let checked = if pid_tgid() >> 32 == 1 {
            signal(10).err().map_or(Err(line!().into()), |_| Ok(()))
        } else {
            signal(10)
                .and(signal_thread(12))
                .map_err(|_| line!().into())
        };
        done(2, checked);
    }
}

#[iter(task)]
fn tasks(ctx: Context<Iterator>, task: KernelPtr<u8>) {
    if task.address() != 0 {
        let printed = seq_print!(ctx, "%s=%d ", command(), 5u32);
        let written = ctx.write(b"raw\n");
        done(3, printed.and(written).map_err(|_| line!().into()));
    }
}

#[fentry(bpf_fentry_test2)]
fn arguments(ctx: Context<FEntry>) {
    done(4, enter(&ctx));
}

#[inline(always)]
fn enter(ctx: &Context<FEntry>) -> Checked {
    check!(ctx.argument_count() == 2);
    check!(ctx.argument(0) == Some(2));
    check!(ctx.argument(1) == Some(3));
    check!(ctx.argument(2).is_none());
    check!(ctx.function_address() != 0);
    Ok(())
}

#[fexit(bpf_fentry_test2)]
fn result(ctx: Context<FExit>) {
    let right = ctx.result() == 5 && ctx.argument(1) == Some(3);
    done(5, if right { Ok(()) } else { Err(line!().into()) });
}

#[kprobe(bpf_fentry_test2)]
fn address(ctx: Context<KProbe>) {
    print!(
        "rsl probe at %pS",
        KernelPtr::<u8>::from_address(ctx.function_address())
    );
    done(6, Ok(()));
}

#[perf_event]
fn sample(ctx: Context<PerfEvent>) {
    let checked = match ctx.counter() {
        Ok(counter) if counter.value != 0 && counter.enabled >= counter.running => Ok(()),
        _ => Err(line!().into()),
    };
    done(7, checked);
}

/// Read, mark and measure a UDP packet over IPv4.
#[tc]
fn packet(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(8, measure(&ctx));
    ctx.pass()
}

#[inline(always)]
fn measure(ctx: &Context<Classifier>) -> Checked {
    check!(good!(ctx.load::<[u8; 2]>(12)) == [8, 0]);
    check!(good!(ctx.load_from::<[u8; 4]>(Layer::Network, 12)) == LOCAL.octets());
    check!(good!(ctx.load_from::<[u8; 2]>(Layer::Link, 12)) == [8, 0]);
    check!(ctx.load::<u8>(5000).is_err());

    check!(ctx.flow_hash() != 0);
    ctx.set_hash(5);
    check!(ctx.hash() == 5);
    ctx.invalidate_hash();
    check!(ctx.hash() == 0);

    let coarse = coarse_ns();
    let now = monotonic_ns();
    check!(coarse != 0 && coarse <= now);
    let later = now + 1_000_000;
    good!(ctx.deliver_at(later));
    check!(ctx.timestamp() == later && ctx.timestamp_type() == 1);

    check!(!ctx.mark_congestion());

    // No checksum in the packet follows, so the device's one has to.
    good!(ctx.store(15, &1u8, Checksum::Update));
    check!(ctx.mark_congestion());
    check!(good!(ctx.load::<u8>(15)) == 3);

    check!(good!(ctx.fits(LOOPBACK, 0)));
    check!(!good!(ctx.fits(LOOPBACK, 70_000)));
    check!(ctx.fits(9999, 0).is_err());

    good!(ctx.clone_to(LOOPBACK, Direction::Egress));
    good!(ctx.clone_to(LOOPBACK, Direction::Ingress));
    check!(ctx.clone_to(9999, Direction::Egress).is_err());

    good!(ctx.set_packet_type(3));
    check!(ctx.packet_type() == 3);
    check!(ctx.set_packet_type(9).is_err());
    Ok(())
}

/// Change the length and the headers of a packet of 64 bytes.
#[tc]
fn shape(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(9, reshape(&ctx));
    ctx.pass()
}

#[inline(always)]
fn reshape(ctx: &Context<Classifier>) -> Checked {
    good!(ctx.pull(64));
    check!(ctx.read::<u8>(63).is_some());
    good!(ctx.resize(100));
    check!(ctx.packet_len() == 100);
    check!(good!(ctx.load::<u8>(99)) == 0);
    good!(ctx.resize(64));

    good!(ctx.push_vlan(0x8100, 5));
    check!(ctx.vlan_present() != 0 && ctx.vlan_tag() == 5);
    check!(ctx.vlan_protocol() == 0x8100);
    good!(ctx.pop_vlan());
    check!(ctx.vlan_present() == 0);

    good!(ctx.adjust_room(8, Layer::Link, 0));
    check!(ctx.packet_len() == 72);
    check!(good!(ctx.load::<u8>(22)) == 0x45);
    good!(ctx.adjust_room(-8, Layer::Link, 0));
    good!(ctx.adjust_room(4, Layer::Network, 0));
    check!(good!(ctx.load::<[u8; 2]>(38)) == 5000u16.to_be_bytes());
    good!(ctx.adjust_room(-4, Layer::Network, 0));
    check!(ctx.packet_len() == 64);

    good!(ctx.change_protocol(0x86dd));
    check!(ctx.ether_type() == 0x86dd && ctx.packet_len() == 84);
    good!(ctx.change_protocol(0x0800));
    check!(ctx.ether_type() == 0x0800 && ctx.packet_len() == 64);

    good!(ctx.grow_front(14));
    check!(ctx.packet_len() == 78);
    check!(good!(ctx.load::<[u8; 2]>(26)) == [8, 0]);
    Ok(())
}

/// Replace the source and a port. The host checks both checksums.
#[tc]
fn translate(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(10, rewrite(&ctx));
    ctx.pass()
}

#[inline(always)]
fn rewrite(ctx: &Context<Classifier>) -> Checked {
    let old = good!(ctx.load::<[u8; 4]>(26));
    let new = [10, 1, 2, 3];
    good!(ctx.replace_ip_checksum(24, old, new));
    good!(ctx.replace_udp_checksum(40, old, new, Covered::Ip4));
    good!(ctx.store(26, &new, Checksum::Keep));

    let old = good!(ctx.load::<[u8; 2]>(36));
    let new = 53u16.to_be_bytes();
    good!(ctx.replace_udp_checksum(40, old, new, Covered::Segment));
    good!(ctx.store(36, &new, Checksum::Keep));

    let time_and_protocol = good!(ctx.load::<[u8; 2]>(22));
    let new = [9, time_and_protocol[1]];
    good!(ctx.replace_ip_checksum(24, time_and_protocol, new));
    good!(ctx.store(22, &new, Checksum::Keep));
    Ok(())
}

/// The same for the source of a TCP segment over IPv6.
#[tc]
fn translate6(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(11, rewrite6(&ctx));
    ctx.pass()
}

#[inline(always)]
fn rewrite6(ctx: &Context<Classifier>) -> Checked {
    let old = good!(ctx.load::<[u8; 16]>(22));
    let new = Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 3, 4, 5, 6).octets();
    good!(ctx.replace_tcp_checksum(70, old, new, Covered::Ip6));
    good!(ctx.store(22, &new, Checksum::Keep));

    // Change only two and four bytes of the destination.
    let old = good!(ctx.load::<[u8; 2]>(38));
    good!(ctx.replace_tcp_checksum(70, old, [0x20, 2], Covered::Ip6));
    good!(ctx.store(38, &[0x20u8, 2], Checksum::Keep));
    let old = good!(ctx.load::<[u8; 4]>(50));
    good!(ctx.replace_tcp_checksum(70, old, [5, 6, 7, 8], Covered::Ip6));
    good!(ctx.store(50, &[5u8, 6, 7, 8], Checksum::Keep));

    let old = good!(ctx.load::<[u8; 4]>(58));
    good!(ctx.replace_tcp_checksum(70, old, [1, 2, 3, 4], Covered::Segment));
    good!(ctx.store(58, &[1u8, 2, 3, 4], Checksum::Keep));
    Ok(())
}

/// The host listens on TCP and UDP port 5001 and has one TCP connection,
/// whose client port it puts into the mark of the packet.
#[tc]
fn sockets(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(12, find(&ctx));
    ctx.pass()
}

#[allow(clippy::cast_possible_truncation)]
#[inline(always)]
fn find(ctx: &Context<Classifier>) -> Checked {
    let server = (LOCAL, 5001);
    check!(ctx.find_udp((LOCAL, 9), (LOCAL, 4999)).is_none());
    check!(ctx.find_tcp((LOCAL6, 9), (LOCAL6, 4999)).is_none());
    {
        let udp = some!(ctx.find_udp((LOCAL, 9), server));
        check!(udp.local_port() == 5001 && udp.protocol() == 17);
        check!(udp.tcp().is_none());
    }
    {
        let udp = some!(ctx.find_udp((LOCAL6, 9), (LOCAL6, 5001)));
        check!(udp.local_ip6() == LOCAL6);
    }
    {
        let waiting = some!(ctx.find_tcp((LOCAL, 9), server));
        let listener = some!(waiting.listener());
        check!(listener.state() == 10);
    }
    let port = good!(ctx.load::<[u8; 2]>(34));
    let connected = some!(ctx.find_tcp((LOCAL, u16::from_be_bytes(port)), server));
    check!(connected.state() == 1);
    let full = some!(connected.full());
    check!(full.protocol() == 6);
    let tcp = some!(connected.tcp());
    check!(tcp.segment_size() != 0 && tcp.bytes_received() == 5);
    Ok(())
}

/// Look up the way to a neighbor of the host's virtual pair, whose index is
/// in the first four bytes of the payload.
#[tc]
fn route(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(13, way(&ctx));
    ctx.pass()
}

const HERE: Ipv4Addr = Ipv4Addr::new(10, 1, 0, 1);
const THERE: Ipv4Addr = Ipv4Addr::new(10, 1, 0, 2);
const NEIGHBOR: [u8; 6] = [2, 0, 0, 0, 0, 2];

#[inline(always)]
fn way(ctx: &Context<Classifier>) -> Checked {
    let interface = good!(ctx.load::<u32>(42));
    let query = RouteQuery::new(HERE, THERE, interface).output();
    let next = good!(ctx.route(&query));
    check!(next.ifindex == interface);
    check!(next.destination_mac == NEIGHBOR);
    check!(next.source_mac != [0; 6]);

    let ports = query.ports(17, 1, 2);

    // SAFETY: The query starts with these bytes of struct bpf_fib_lookup.
    let start = unsafe { (&raw const ports).cast::<[u8; 6]>().read() };
    check!(start == [2, 17, 0, 1, 0, 2]);
    let bare = good!(ctx.route(&ports.without_neighbor()));
    check!(bare.ifindex == interface && bare.destination_mac == [0; 6]);

    // Nobody answers for this address, and nothing so long fits.
    let absent = RouteQuery::new(HERE, Ipv4Addr::new(10, 1, 0, 9), interface);
    check!(ctx.route(&absent.output()) == Err(7));
    check!(ctx.route(&query.length(9000)) == Err(8));

    // The first network has a route but nobody at this address, and the
    // second one has no route.
    let here = Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1);
    let absent = Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 9);
    let absent = RouteQuery::new(here, absent, interface).output();
    check!(ctx.route(&absent) == Err(7));
    let nowhere = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1);
    let nowhere = RouteQuery::new(here, nowhere, interface).output();
    check!(ctx.route(&nowhere) == Err(4));
    Ok(())
}

#[tc]
fn redirect(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(14, Ok(()));
    ctx.redirect(LOOPBACK, Direction::Ingress)
}

#[tc]
fn redirect_peer(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(15, Ok(()));
    ctx.redirect_peer(LOOPBACK)
}

#[tc]
fn redirect_neighbor(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(16, Ok(()));
    match ctx.mark() {
        0 => ctx.redirect_neighbor(LOOPBACK, None),
        _ => ctx.redirect_neighbor(LOOPBACK, Some(IpAddr::V6(LOCAL6))),
    }
}

#[lwt_xmit]
fn redirect_route(ctx: Context<RouteTransmit>) -> Verdict<RouteTransmit> {
    done(17, Ok(()));
    ctx.redirect(LOOPBACK, Direction::Egress)
}

/// Send a datagram through the interface that its payload names, in the way
/// that its port selects.
#[tcx_ingress]
fn forward(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    let (Ok(port), Ok(interface)) = (ctx.load(36), ctx.load::<u32>(42)) else {
        return ctx.pass();
    };
    let port = u16::from_be_bytes(port);
    if !(5003..=5008).contains(&port) {
        return ctx.pass();
    }
    let checked = match port {
        5004 => readdress(&ctx),
        5008 => ctx
            .clone_to(interface, Direction::Ingress)
            .map_err(|_| line!().into()),
        _ => Ok(()),
    };
    done(18, checked);
    match port {
        5003 => ctx.redirect_neighbor(interface, Some(IpAddr::V4(THERE))),
        5004 => ctx.redirect_neighbor(interface, None),
        5005 => ctx.redirect_neighbor(interface, Some(IpAddr::V6(EVERYBODY))),
        5006 => ctx.redirect(interface, Direction::Egress),
        5007 => ctx.redirect(interface, Direction::Ingress),
        _ => ctx.drop(),
    }
}

/// All machines on a link. Linux knows the link address for this one.
const EVERYBODY: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 1);

/// Linux looks up the route for the addresses in the packet.
#[inline(always)]
fn readdress(ctx: &Context<TcxIngress>) -> Checked {
    for (at, new) in [(26, HERE), (30, THERE)] {
        let old = good!(ctx.load::<[u8; 4]>(at));
        good!(ctx.replace_ip_checksum(24, old, new.octets()));
        good!(ctx.store(at, &new.octets(), Checksum::Keep));
    }
    Ok(())
}

/// See at which end of the pair a datagram arrives, and for whom.
#[tcx_ingress]
fn arrived(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    let (Ok(port), Ok(interface)) = (ctx.load(36), ctx.load::<u32>(42)) else {
        return ctx.pass();
    };
    let Ok([first, .., last]) = ctx.load::<[u8; 6]>(0) else {
        return ctx.pass();
    };
    let port = u16::from_be_bytes(port);
    if (5003..=5008).contains(&port) {
        let slot = if ctx.ingress_ifindex() == interface {
            37
        } else {
            38
        };
        let mac = u64::from(first) << 8 | u64::from(last);
        note(slot, mac << 16 | u64::from(port));
    }
    ctx.drop()
}

/// Give a datagram for port 5002 to the socket on port 5001.
#[tcx_ingress]
fn steal(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    if ctx.load(36) == Ok(5002u16.to_be_bytes()) {
        done(19, give(&ctx));
    }
    ctx.pass()
}

#[inline(always)]
fn give(ctx: &Context<TcxIngress>) -> Checked {
    let socket = some!(ctx.find_udp((LOCAL, 9), (LOCAL, 5001)));
    good!(ctx.assign(&socket));
    Ok(())
}

/// See who sends a datagram to port 5001.
#[tcx_egress]
fn sender(ctx: Context<TcxEgress>) -> Verdict<TcxEgress> {
    if ctx.load(36) == Ok(5001u16.to_be_bytes()) {
        done(20, identify(&ctx));
    }
    ctx.pass()
}

#[inline(always)]
fn identify(ctx: &Context<TcxEgress>) -> Checked {
    check!(ctx.socket_cookie() != 0);
    check!(ctx.socket_uid() == 0);
    check!(ctx.cgroup_id() != 0);
    check!(ctx.network_cookie() != 0);
    Ok(())
}

/// Change a frame of 64 bytes before the network stack sees it.
#[xdp]
fn frame(ctx: Context<Xdp>) -> Verdict<Xdp> {
    done(21, reframe(&ctx));
    ctx.redirect(LOOPBACK)
}

#[inline(always)]
fn reframe(ctx: &Context<Xdp>) -> Checked {
    check!(ctx.packet_len() == 64);
    check!(good!(ctx.load::<[u8; 2]>(12)) == [8, 0]);
    good!(ctx.store(0, &[1u8, 2]));
    check!(some!(ctx.read::<[u8; 2]>(0)) == [1, 2]);
    check!(ctx.load::<u8>(64).is_err());

    good!(ctx.adjust_metadata(-4));
    check!(ctx.write_metadata(0, &7u32));
    check!(some!(ctx.read_metadata::<u32>(0)) == 7);
    good!(ctx.adjust_metadata(4));

    good!(ctx.adjust_front(-4));
    check!(ctx.write(0, &[9u8; 4]));
    good!(ctx.adjust_end(6));
    check!(ctx.packet_len() == 74);
    check!(good!(ctx.load::<[u8; 2]>(72)) == [0, 0]);
    good!(ctx.adjust_end(-10));
    check!(ctx.adjust_end(-60).is_err());

    check!(good!(ctx.fits(LOOPBACK, 0)));
    let query = RouteQuery::new(LOCAL, LOCAL, LOOPBACK).output();
    check!(ctx.route(&query) == Err(4));
    check!(ctx.find_udp((LOCAL, 9), (LOCAL, 5001)).is_some());
    check!(ctx.find_tcp((LOCAL, 9), (LOCAL, 4999)).is_none());
    Ok(())
}

/// Turn "hello" into ">>ello", hold "c" back until two more bytes are there,
/// and judge "abcdef" in parts of two bytes.
#[sk_msg]
fn message(ctx: Context<SocketSend>) -> Verdict<SocketSend> {
    done(22, edit(&ctx));
    ctx.pass()
}

#[inline(always)]
fn edit(ctx: &Context<SocketSend>) -> Checked {
    check!(ctx.network_cookie() != 0);
    match ctx.size() {
        1 => ctx.cork(3),
        5 => {
            good!(ctx.pull(0, 5));
            check!(some!(ctx.read::<[u8; 5]>(0)) == *b"hello");
            good!(ctx.insert(0, 2));
            good!(ctx.pull(0, 2));
            check!(ctx.write(0, b">>"));
            good!(ctx.remove(2, 1));
        }
        6 => ctx.apply(2),
        2..=4 => {}
        _ => return Err(line!().into()),
    }
    Ok(())
}

const REFUSED: u16 = 111;

#[cgroup_connect4]
fn refuse_connect(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    note(23, 0);
    ctx.deny_with(REFUSED)
}

#[cgroup_sock_create]
fn refuse_create(ctx: Context<CgroupSock>) -> Verdict<CgroupSock> {
    let known = ctx.socket_cookie() != 0 && ctx.network_cookie() != 0;
    done(24, if known { Ok(()) } else { Err(line!().into()) });
    ctx.deny_with(REFUSED)
}

#[cgroup_setsockopt]
fn refuse_option(ctx: Context<CgroupSockOpt>) -> Verdict<CgroupSockOpt> {
    let known = ctx.network_cookie() != 0;
    done(25, if known { Ok(()) } else { Err(line!().into()) });
    ctx.deny_with(REFUSED)
}

#[cgroup_dev]
fn refuse_device(ctx: Context<CgroupDevice>) -> Verdict<CgroupDevice> {
    note(26, 0);
    ctx.deny_with(REFUSED)
}

#[lsm_cgroup(socket_bind)]
fn refuse_bind(ctx: Context<LsmCgroup>) -> Verdict<LsmCgroup> {
    note(27, 0);
    ctx.deny_with(REFUSED)
}

/// Refuse to read the domain name, and replace what a call writes to it.
#[cgroup_sysctl]
fn setting(ctx: Context<CgroupSysctl>) -> Verdict<CgroupSysctl> {
    if ctx.writes() {
        done(28, replace(&ctx));
        ctx.allow()
    } else {
        ctx.deny_with(REFUSED)
    }
}

#[inline(always)]
fn replace(ctx: &Context<CgroupSysctl>) -> Checked {
    check!(good!(ctx.path::<24>()).is(c"kernel/domainname"));
    check!(good!(ctx.name::<16>()).is(c"domainname"));
    check!(ctx.name::<8>().is_err());
    check!(good!(ctx.current::<16>()).is(c"before\n"));
    check!(good!(ctx.new_value::<16>()).is(c"asked"));
    good!(ctx.replace(b"given"));
    Ok(())
}

/// Let a connection start from another address, with a mark.
#[cgroup_connect4]
fn source(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    done(29, choose(&ctx));
    ctx.allow()
}

/// See which cgroup made the socket of a datagram for port 5001.
#[cgroup_egress]
fn owner(ctx: Context<CgroupEgress>) -> Verdict<CgroupEgress> {
    done(36, belongs(&ctx));
    ctx.pass()
}

#[inline(always)]
fn belongs(ctx: &Context<CgroupEgress>) -> Checked {
    let socket = some!(ctx.socket());
    let full = some!(socket.full());
    check!(full.cgroup_id() == ctx.cgroup_id() && ctx.cgroup_id() != 0);
    Ok(())
}

const SOL_SOCKET: i32 = 1;
const SO_MARK: i32 = 36;
const IPPROTO_TCP: i32 = 6;
const TCP_CONGESTION: i32 = 13;

#[inline(always)]
fn choose(ctx: &Context<CgroupSockAddr>) -> Checked {
    check!(ctx.socket_cookie() != 0 && ctx.network_cookie() != 0);
    good!(ctx.bind((Ipv4Addr::new(127, 0, 0, 9), 0)));
    good!(ctx.set_socket_option(SOL_SOCKET, SO_MARK, &9i32));
    check!(good!(ctx.socket_option::<i32>(SOL_SOCKET, SO_MARK)) == 9);
    check!(ctx.socket_option::<i32>(SOL_SOCKET, 9999).is_err());
    check!(ctx.find_tcp((LOCAL, 9), (LOCAL, 5001)).is_some());
    Ok(())
}

#[cgroup_connect6]
fn source6(ctx: Context<CgroupSockAddr>) -> Verdict<CgroupSockAddr> {
    done(30, ctx.bind((LOCAL6, 5009)).map_err(|_| line!().into()));
    ctx.allow()
}

/// An option of our own in the header of every segment.
const OPTION: [u8; 4] = [0xb5, 4, 0x72, 0x73];

#[sockops]
fn connection(ctx: Context<SockOps>) {
    const ACTIVE_ESTABLISHED: u32 = 4;
    const PASSIVE_ESTABLISHED: u32 = 5;
    const PARSE: u32 = 13;
    const RESERVE: u32 = 14;
    const WRITE: u32 = 15;
    match ctx.operation() {
        ACTIVE_ESTABLISHED => done(31, begin(&ctx)),
        PASSIVE_ESTABLISHED => done(32, ctx.set_callbacks(16).map_err(|_| line!().into())),
        RESERVE => done(33, ctx.reserve_option(4).map_err(|_| line!().into())),
        WRITE => done(34, ctx.store_option(&OPTION).map_err(|_| line!().into())),
        PARSE if ctx.header_option::<4>(0xb5) == Ok(OPTION) => done(35, Ok(())),
        _ => {}
    }
}

#[inline(always)]
fn begin(ctx: &Context<SockOps>) -> Checked {
    check!(ctx.socket_cookie() != 0 && ctx.network_cookie() != 0);
    let name: Text<16> = good!(ctx.socket_option(IPPROTO_TCP, TCP_CONGESTION));
    check!(!name.is(c""));
    good!(ctx.set_callbacks(64));
    check!(ctx.callbacks() == 64);
    Ok(())
}
