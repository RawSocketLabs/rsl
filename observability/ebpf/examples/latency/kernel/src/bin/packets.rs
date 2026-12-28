//! One pass-through observer per packet hook, plus a second ingress
//! observer to prove that the classifier chain continues. The guest
//! supplies a private loopback interface, cgroup and UDP sockets.

#![no_std]
#![no_main]

use rsl_ebpf::producer::Counters;
use rsl_ebpf::producer::context::{
    CgroupEgress, CgroupIngress, Context, SocketFilter, TcxEgress, TcxIngress, Verdict, Xdp,
};
use rsl_ebpf::producer::{
    cgroup_egress, cgroup_ingress, map, socket, tcx_egress, tcx_ingress, xdp,
};

rsl_ebpf::object!(license: "GPL");

#[map]
static PACKETS: Counters = Counters::new(7);

#[socket]
fn receive(ctx: Context<SocketFilter>) -> Verdict<SocketFilter> {
    if ctx.packet_len() >= 8 {
        let _ = PACKETS.increment(0);
    }
    ctx.pass()
}

#[xdp]
fn device(ctx: Context<Xdp>) -> Verdict<Xdp> {
    if ctx.ingress_ifindex() != 0 {
        let _ = PACKETS.increment(1);
    }
    ctx.pass()
}

#[tcx_ingress]
fn incoming(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    if ctx.packet_len() >= 8 {
        let _ = PACKETS.increment(2);
    }
    ctx.pass()
}

#[tcx_ingress]
fn downstream(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    if ctx.packet_len() >= 8 {
        let _ = PACKETS.increment(3);
    }
    ctx.pass()
}

#[tcx_egress]
fn outgoing(ctx: Context<TcxEgress>) -> Verdict<TcxEgress> {
    if ctx.packet_len() >= 8 {
        let _ = PACKETS.increment(4);
    }
    ctx.pass()
}

#[cgroup_ingress]
fn group_in(ctx: Context<CgroupIngress>) -> Verdict<CgroupIngress> {
    if ctx.packet_len() >= 8 {
        let _ = PACKETS.increment(5);
    }
    ctx.pass()
}

#[cgroup_egress]
fn group_out(ctx: Context<CgroupEgress>) -> Verdict<CgroupEgress> {
    if ctx.packet_len() >= 8 {
        let _ = PACKETS.increment(6);
    }
    ctx.pass()
}
