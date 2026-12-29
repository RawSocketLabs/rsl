//! One program for each place that decides about packets or sockets, apart
//! from the observers in `packets.rs`.

#![no_std]
#![no_main]

use core::net::Ipv4Addr;

use rsl_ebpf::producer::context::{
    Action, Classifier, Context, FlowDissector, Netfilter, Netkit, ReusePort, Route, RouteReceive,
    RouteTransmit, SocketLookup, SocketReceive, SocketSend, StreamParser, TcxIngress, Verdict, Xdp,
};
use rsl_ebpf::producer::{
    flow_dissector, lwt_in, lwt_out, lwt_seg6local, lwt_xmit, netfilter, netkit_peer,
    netkit_primary, sk_lookup, sk_msg, sk_reuseport, sk_reuseport_migrate, sk_skb_stream_parser,
    sk_skb_stream_verdict, sk_skb_verdict, tc, tc_action, tcx_ingress, xdp, xdp_cpumap, xdp_devmap,
};

#[path = "../notes.rs"]
mod notes;

use notes::note;

rsl_ebpf::object!(license: "GPL");

/// Length of the guest's test frame. The kernel sends packets of its own.
const FRAME: u32 = 64;

#[netfilter]
fn filter(ctx: Context<Netfilter>) -> Verdict<Netfilter> {
    note(0, 0);
    ctx.drop()
}

#[sk_lookup]
fn lookup(ctx: Context<SocketLookup>) -> Verdict<SocketLookup> {
    if ctx.local_ip4() == Ipv4Addr::LOCALHOST && ctx.local_port() == 4000 {
        note(1, u64::from(ctx.protocol()));
        ctx.drop()
    } else {
        ctx.pass()
    }
}

/// Describe any packet as UDP between two fixed addresses.
#[flow_dissector]
fn dissect(ctx: Context<FlowDissector>) -> Verdict<FlowDissector> {
    let keys = ctx.keys();
    note(2, u64::from(keys.network_offset()));
    keys.set_transport_offset(keys.network_offset() + 20);
    keys.set_address_type(0x0800);
    keys.set_ether_type(0x0800);
    keys.set_ip_protocol(17);
    keys.set_ip4(Ipv4Addr::new(192, 0, 2, 1), Ipv4Addr::new(192, 0, 2, 2));
    keys.set_source_port(1);
    keys.set_destination_port(2);
    keys.set_flow_label(0x1_2340);
    keys.set_flow_label(keys.flow_label() + 5);
    ctx.pass()
}

#[sk_reuseport]
fn choose(ctx: Context<ReusePort>) -> Verdict<ReusePort> {
    // The packet starts at its UDP header, and the destination comes second.
    let port = ctx.read::<[u8; 2]>(2).map_or(0, u16::from_be_bytes);
    note(3, u64::from(port));
    ctx.drop()
}

#[sk_reuseport_migrate]
fn migrate(ctx: Context<ReusePort>) -> Verdict<ReusePort> {
    // Linux also asks for new packets and connections, which have no socket.
    let peer = ctx.migrating().map_or(0, |socket| socket.remote_port());
    note(4, u64::from(peer));
    ctx.pass()
}

#[sk_msg]
fn message(ctx: Context<SocketSend>) -> Verdict<SocketSend> {
    note(5, u64::from(ctx.size()));
    if ctx.size() == 5 {
        ctx.drop()
    } else {
        ctx.pass()
    }
}

#[sk_skb_verdict]
fn data(ctx: Context<SocketReceive>) -> Verdict<SocketReceive> {
    note(6, u64::from(ctx.packet_len()));
    ctx.drop()
}

/// Split the stream into messages of four bytes.
#[sk_skb_stream_parser]
fn parse(_: Context<StreamParser>) -> i32 {
    note(7, 0);
    4
}

#[sk_skb_stream_verdict]
fn parsed(ctx: Context<SocketReceive>) -> Verdict<SocketReceive> {
    note(8, u64::from(ctx.packet_len()));
    ctx.pass()
}

#[netkit_primary]
fn primary(ctx: Context<Netkit>) -> Verdict<Netkit> {
    if ctx.packet_len() != FRAME {
        return ctx.pass();
    }
    note(9, 0);
    ctx.drop()
}

#[netkit_peer]
fn peer(ctx: Context<Netkit>) -> Verdict<Netkit> {
    if ctx.packet_len() == FRAME {
        note(10, 0);
    }
    ctx.pass()
}

#[tc]
fn classify(ctx: Context<Classifier>) -> Verdict<Classifier> {
    note(11, u64::from(ctx.ether_type()));
    ctx.drop()
}

#[tc_action]
fn act(ctx: Context<Action>) -> Verdict<Action> {
    note(12, u64::from(ctx.ether_type()));
    ctx.next()
}

#[lwt_in]
fn route_in(ctx: Context<RouteReceive>) -> Verdict<RouteReceive> {
    note(13, u64::from(ctx.ether_type()));
    ctx.pass()
}

#[lwt_out]
fn route_out(ctx: Context<Route>) -> Verdict<Route> {
    note(14, u64::from(ctx.ether_type()));
    ctx.drop()
}

#[lwt_xmit]
fn route_transmit(ctx: Context<RouteTransmit>) -> Verdict<RouteTransmit> {
    note(15, u64::from(ctx.ether_type()));
    ctx.reroute()
}

#[lwt_seg6local]
fn segment(ctx: Context<Route>) -> Verdict<Route> {
    note(16, u64::from(ctx.ether_type()));
    ctx.pass()
}

/// Exchange the two Ethernet addresses and send the packet back.
#[xdp(frags)]
fn reflect(ctx: Context<Xdp>) -> Verdict<Xdp> {
    let Some([to, from]) = ctx.read::<[[u8; 6]; 2]>(0) else {
        return ctx.abort();
    };
    if !ctx.write(0, &[from, to]) {
        return ctx.abort();
    }
    note(17, u64::from(from[0]));
    ctx.transmit()
}

/// Change a byte that the caller of the test run looks at.
#[tcx_ingress]
fn edit(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    ctx.set_mark(9);
    ctx.set_scratch(1, 5);
    if ctx.write(6, &[1u8, 2, 3, 4, 5, 6]) && ctx.mark() == 9 {
        note(18, u64::from(ctx.scratch(1)));
        ctx.accept()
    } else {
        ctx.drop()
    }
}

/// Read at an offset that the packet itself contains.
#[tcx_ingress]
fn seek(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    let Some(length) = ctx.read::<[u8; 2]>(16).map(u16::from_be_bytes) else {
        return ctx.drop();
    };
    match ctx.read::<[u8; 8]>(usize::from(length)) {
        Some(bytes) => {
            note(23, u64::from_be_bytes(bytes));
            ctx.pass()
        }
        None => ctx.drop(),
    }
}

#[xdp]
fn bound(ctx: Context<Xdp>) -> Verdict<Xdp> {
    if ctx.read::<[u8; FRAME as usize]>(0).is_some() && ctx.read::<u8>(FRAME as usize).is_none() {
        note(19, u64::from(ctx.queue()));
    }
    ctx.pass()
}

#[tcx_ingress]
fn first(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    note(20, 1);
    ctx.pass()
}

#[tcx_ingress]
fn second(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    note(20, 2);
    ctx.pass()
}

/// Skip the rest of the chain.
#[tcx_ingress]
fn last(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    note(20, 3);
    ctx.accept()
}

#[xdp_devmap]
fn departing(ctx: Context<Xdp>) -> Verdict<Xdp> {
    note(21, u64::from(ctx.egress_ifindex()));
    ctx.pass()
}

#[xdp_cpumap]
fn moved(ctx: Context<Xdp>) -> Verdict<Xdp> {
    note(22, 0);
    ctx.pass()
}
