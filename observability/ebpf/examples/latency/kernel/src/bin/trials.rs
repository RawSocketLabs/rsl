//! Programs that show how a test run called them.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{
    Checksum, Context, RawTracePoint, SocketLookup, TcxIngress, Verdict, Xdp,
};
use rsl_ebpf::producer::{SocketMap, cpu, map, raw_tp, sk_lookup, tcx_ingress, xdp};

#[path = "../notes.rs"]
mod notes;

use notes::note;

rsl_ebpf::object!(license: "GPL");

#[map]
static SERVERS: SocketMap = SocketMap::new(1);

#[xdp]
fn arrive(ctx: Context<Xdp>) -> Verdict<Xdp> {
    note(0, ctx.packet_len());
    ctx.pass()
}

/// Count the runs in the packet's mark.
#[tcx_ingress]
fn colour(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    note(1, ctx.mark().into());
    ctx.set_mark(ctx.mark() + 1);
    ctx.pass()
}

/// Change a byte behind the back of the packet's sum.
#[tcx_ingress]
fn spoil(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    let stored = ctx.store(50, &0xffu8, Checksum::Keep);
    note(2, stored.is_err().into());
    ctx.pass()
}

#[raw_tp(sys_enter)]
fn place(_ctx: Context<RawTracePoint>, first: u64, second: u64) {
    note(3, (u64::from(cpu()) << 32) + first + second);
}

#[sk_lookup]
fn find(ctx: Context<SocketLookup>) -> Verdict<SocketLookup> {
    let found = ctx.local_port() == 4000
        && SERVERS
            .get(0)
            .is_some_and(|server| ctx.assign(&server).is_ok());
    note(4, found.into());
    ctx.pass()
}
