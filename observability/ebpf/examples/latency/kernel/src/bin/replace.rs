//! Programs with functions that other programs replace while they run, and
//! the replacements.

#![no_std]
#![no_main]

use rsl_ebpf::Plain;
use rsl_ebpf::producer::context::{
    Action, CgroupDevice, CgroupEgress, CgroupIngress, CgroupSock, CgroupSockAddr, CgroupSockOpt,
    CgroupSysctl, Classifier, Context, FlowDissector, KProbe, Netfilter, Netkit, PerfEvent,
    RawTracePoint, ReusePort, Route, RouteReceive, RouteTransmit, SockOps, SocketFilter,
    SocketLookup, SocketReceive, SocketSend, TcxEgress, TcxIngress, Verdict, Xdp,
};
use rsl_ebpf::producer::{
    KernelPtr, cgroup_connect4, cgroup_dev, cgroup_egress, cgroup_ingress, cgroup_setsockopt,
    cgroup_sock_create, cgroup_sysctl, flow_dissector, freplace, kprobe, lwt_in, lwt_out,
    lwt_seg6local, lwt_xmit, netfilter, netkit_primary, perf_event, raw_tp, rcu, replaceable,
    sk_lookup, sk_msg, sk_reuseport, sk_skb_verdict, socket, sockops, syscall, tc, tc_action,
    tcx_egress, tcx_ingress, xdp,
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

/// The number of the original, and an odd one for its replacement.
#[replaceable]
fn answer() -> u32 {
    40
}

/// A program whose own context has no name for Linux. It may sleep, and since
/// 7.4 Linux replaces only what is called where nothing sleeps.
#[syscall]
fn asked() {
    let number = rcu(answer);
    note(9, u64::from(number));
}

#[freplace(answer)]
fn odd() -> u32 {
    41
}

/// In `contracts.bpf.c`, where Clang compiled the original.
#[freplace(judged_in_c)]
fn from_rust(number: u32) -> i32 {
    note(8, u64::from(number));
    -9
}

/// A program for each kind whose context Linux knows by name, and a
/// replacement for all of it that decides otherwise.
macro_rules! whole {
    ($($attribute:ident $kind:ident $old:ident $new:ident $slot:literal
        = $before:literal => $after:literal;)*) => {$(
        #[$attribute]
        fn $old(_: Context<$kind>) -> Verdict<$kind> {
            Verdict::from_code($before)
        }

        #[freplace($old)]
        fn $new(_: Context<$kind>) -> Verdict<$kind> {
            note($slot, 0);
            Verdict::from_code($after)
        }
    )*};
}

whole! {
    tcx_ingress TcxIngress packet new_packet 10 = 0 => 2;
    tcx_egress TcxEgress leaving new_leaving 11 = 0 => 2;
    netkit_primary Netkit virtual_device new_virtual_device 12 = 0 => 2;
    tc Classifier classify new_classify 13 = 0 => 2;
    tc_action Action act new_act 14 = 0 => 2;
    lwt_in RouteReceive route_in new_route_in 15 = 0 => 2;
    lwt_out Route route_out new_route_out 16 = 0 => 2;
    lwt_xmit RouteTransmit route_transmit new_route_transmit 17 = 0 => 2;
    cgroup_ingress CgroupIngress group_in new_group_in 19 = 1 => 0;
    cgroup_egress CgroupEgress group_out new_group_out 20 = 1 => 0;
    socket SocketFilter copy new_copy 21 = 64 => 0;
    flow_dissector FlowDissector dissect new_dissect 22 = 0 => 2;
    netfilter Netfilter filter new_filter 23 = 1 => 0;
    cgroup_sock_create CgroupSock create new_create 24 = 1 => 0;
    cgroup_connect4 CgroupSockAddr connect new_connect 25 = 1 => 0;
    cgroup_setsockopt CgroupSockOpt option new_option 26 = 1 => 0;
    cgroup_sysctl CgroupSysctl setting new_setting 27 = 1 => 0;
    cgroup_dev CgroupDevice device new_device 28 = 1 => 0;
    sk_reuseport ReusePort share new_share 29 = 1 => 0;
    sk_lookup SocketLookup lookup new_lookup 30 = 1 => 0;
    sk_msg SocketSend message new_message 31 = 1 => 0;
    sk_skb_verdict SocketReceive data new_data 32 = 1 => 0;
}

/// Linux has no test run for this kind, so both programs leave a note.
#[lwt_seg6local]
fn segment(ctx: Context<Route>) -> Verdict<Route> {
    note(37, 0);
    ctx.drop()
}

#[freplace(segment)]
fn new_segment(ctx: Context<Route>) -> Verdict<Route> {
    note(18, 0);
    ctx.drop()
}

/// Programs that only observe, and their replacements, which still have to
/// give Linux a number.
macro_rules! observers {
    ($($attribute:ident $kind:ident $old:ident $new:ident $slot:literal;)*) => {$(
        #[$attribute]
        fn $old(_: Context<$kind>) {}

        #[freplace($old)]
        fn $new(_: Context<$kind>) -> u32 {
            note($slot, 0);
            0
        }
    )*};
}

observers! {
    kprobe KProbe probe new_probe 33;
    perf_event PerfEvent sample new_sample 34;
    raw_tp RawTracePoint event new_event 35;
    sockops SockOps connection new_connection 36;
}
