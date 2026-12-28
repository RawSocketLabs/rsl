//! Programs with functions that other programs replace while they run, and
//! the replacements.

#![no_std]
#![no_main]

use rsl_ebpf::Plain;
use rsl_ebpf::producer::context::{
    CgroupDevice, CgroupSock, CgroupSockAddr, CgroupSockOpt, CgroupSysctl, Context, KProbe,
    Netfilter, PerfEvent, RawTracePoint, ReusePort, SockOps, SocketLookup, SocketSend, TcxIngress,
    Verdict, Xdp,
};
use rsl_ebpf::producer::{
    KernelPtr, cgroup_connect4, cgroup_dev, cgroup_setsockopt, cgroup_sock_create, cgroup_sysctl,
    freplace, kprobe, netfilter, perf_event, raw_tp, replaceable, sk_lookup, sk_msg, sk_reuseport,
    sockops, tcx_ingress, xdp,
};

#[path = "../notes.rs"]
mod notes;

use notes::note;

rsl_ebpf::object!(license: "GPL");

#[derive(Clone, Copy, Plain)]
#[repr(C)]
pub struct Visit {
    pub length: u32,
    pub guests: u32,
}

/// What `judge` adds up.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
pub struct Score {
    pub points: u64,
}

/// Every kind of parameter that is not a context.
#[replaceable]
fn judge(visit: &Visit, score: &mut Score, bias: i16, strict: bool, at: KernelPtr<u8>) -> bool {
    score.points += u64::from(visit.guests);
    strict && bias < 0 && at.address() == 7
}

/// Does nothing until it is replaced, so its call must survive.
#[replaceable]
fn idle() {}

/// The same code as `idle`, which must stay a function of its own.
#[replaceable]
fn quiet() {}

#[replaceable]
fn decide(ctx: Context<Xdp>) -> Verdict<Xdp> {
    ctx.pass()
}

/// Its replacement returns more than fits.
#[replaceable]
fn byte() -> u8 {
    7
}

#[xdp]
fn narrow(ctx: Context<Xdp>) -> Verdict<Xdp> {
    note(7, u64::from(byte()));
    ctx.pass()
}

/// Linux does not compare the width of a result.
#[freplace(byte)]
fn wide() -> u64 {
    300
}

/// Notes one decimal digit for the judgement and the points above it.
fn visit(slot: u32, ctx: Context<Xdp>) -> Verdict<Xdp> {
    let visit = Visit {
        length: 60,
        guests: 3,
    };
    let mut score = Score { points: 1 };
    let good = judge(&visit, &mut score, -2, true, KernelPtr::from_address(7));
    note(slot, score.points * 10 + u64::from(good));
    idle();
    quiet();
    decide(ctx)
}

#[xdp]
fn first(ctx: Context<Xdp>) -> Verdict<Xdp> {
    visit(0, ctx)
}

#[xdp]
fn second(ctx: Context<Xdp>) -> Verdict<Xdp> {
    visit(1, ctx)
}

#[freplace(judge)]
fn harsh(visit: &Visit, score: &mut Score, bias: i16, strict: bool, at: KernelPtr<u8>) -> bool {
    let expected = visit.length == 60 && bias == -2 && strict && at.address() == 7;
    score.points = if expected { 50 } else { 90 };
    false
}

#[freplace(quiet)]
fn loud() {
    note(2, 5);
}

#[freplace(decide)]
fn refuse(ctx: Context<Xdp>) -> Verdict<Xdp> {
    note(3, ctx.packet_len());
    ctx.drop()
}

/// Replaces a whole program.
#[freplace]
fn instead(ctx: Context<Xdp>) -> Verdict<Xdp> {
    note(4, 0);
    ctx.transmit()
}

/// Has another number of parameters.
#[freplace(decide)]
fn misfit(_: Context<Xdp>, _: u32) -> Verdict<Xdp> {
    Verdict::from_code(2)
}

mod other {
    use super::{Context, KernelPtr, Plain, Score, Verdict, Xdp, freplace, replaceable, xdp};

    /// Longer than the structure that the original gets.
    #[derive(Clone, Copy, Plain)]
    #[repr(C)]
    pub struct Visit {
        pub length: u32,
        pub guests: u32,
        pub secret: u64,
    }

    #[replaceable]
    fn measure(visit: &Visit, _: &mut Score, _: i16, _: bool, _: KernelPtr<u8>) -> bool {
        visit.secret == 0
    }

    #[xdp]
    fn third(ctx: Context<Xdp>) -> Verdict<Xdp> {
        let visit = Visit {
            length: 0,
            guests: 0,
            secret: 0,
        };
        let mut score = Score { points: 0 };
        if measure(&visit, &mut score, 0, true, KernelPtr::from_address(0)) {
            ctx.pass()
        } else {
            ctx.drop()
        }
    }

    #[freplace(judge)]
    fn greedy(visit: &Visit, score: &mut Score, _: i16, _: bool, _: KernelPtr<u8>) -> bool {
        score.points = visit.secret;
        true
    }
}

/// A program for each context that Linux knows by name, and a replacement
/// for all of it.
macro_rules! whole {
    ($($attribute:ident $kind:ident $old:ident $new:ident = $code:literal;)*) => {$(
        #[$attribute]
        fn $old(_: Context<$kind>) -> Verdict<$kind> {
            Verdict::from_code($code)
        }

        #[freplace($old)]
        fn $new(_: Context<$kind>) -> Verdict<$kind> {
            note(5, 0);
            Verdict::from_code($code)
        }
    )*};
}

whole! {
    tcx_ingress TcxIngress packet new_packet = 0;
    cgroup_sock_create CgroupSock create new_create = 1;
    cgroup_connect4 CgroupSockAddr connect new_connect = 1;
    cgroup_setsockopt CgroupSockOpt option new_option = 1;
    cgroup_sysctl CgroupSysctl setting new_setting = 1;
    cgroup_dev CgroupDevice device new_device = 1;
    sk_reuseport ReusePort share new_share = 1;
    sk_lookup SocketLookup lookup new_lookup = 1;
    sk_msg SocketSend message new_message = 1;
    netfilter Netfilter filter new_filter = 1;
}

/// The same for programs that decide nothing. Linux still gets a number.
macro_rules! observers {
    ($($attribute:ident $kind:ident $old:ident $new:ident;)*) => {$(
        #[$attribute]
        fn $old(_: Context<$kind>) {}

        #[freplace($old)]
        fn $new(_: Context<$kind>) -> u32 {
            note(6, 0);
            0
        }
    )*};
}

observers! {
    kprobe KProbe probe new_probe;
    perf_event PerfEvent sample new_sample;
    raw_tp RawTracePoint event new_event;
    sockops SockOps connection new_connection;
}
