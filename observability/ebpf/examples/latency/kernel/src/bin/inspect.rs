//! A quiet program for most kinds of link, so that the host can ask Linux
//! where each one is, and a program that writes text for its owner.

#![no_std]
#![no_main]

use rsl_ebpf::Stream;
use rsl_ebpf::producer::context::{
    CgroupSock, Context, KProbeSession, LsmCgroup, Netfilter, Netkit, SocketLookup, SocketSend,
    TcxIngress, Verdict, Xdp,
};
use rsl_ebpf::producer::{
    HashMap, KernelPtr, cgroup_sock_create, command, fentry, fentry_multi, fmod_ret, iter, kprobe,
    kprobe_session, kretprobe_multi, lsm_cgroup, map, netfilter, netkit_peer, output, perf_event,
    print_stack, raw_tp, sk_lookup, sk_msg, syscall, tcx_ingress, tp_btf, tracepoint, uprobe_multi,
    uretprobe, xdp,
};

#[path = "../notes.rs"]
mod notes;

use notes::note;

rsl_ebpf::object!(license: "GPL");

/// No program uses this map until the host binds it to one.
#[map]
static LABELS: HashMap<u32, u64> = HashMap::new(4);

/// Write to both streams. The name of the thread can have any bytes.
#[syscall]
fn speak() {
    output!(Stream::Output, "plain\n");
    output!(
        Stream::Output,
        "%d of %llu by %s\n",
        -3i32,
        1u64 << 40,
        command()
    );
    output!(Stream::Errors, "wrong\n");
    print_stack(Stream::Errors);
    note(0, 0);
}

/// Write until Linux has no room left.
#[syscall]
fn shout() {
    for _ in 0..200 {
        output!(
            Stream::Output,
            "%0200d%0200d%0200d%0200d\n",
            1u32,
            2u32,
            3u32,
            4u32
        );
    }
    note(1, 0);
}

#[raw_tp(sys_enter)]
fn raw() {}

#[tp_btf(sys_enter)]
fn typed() {}

#[tracepoint(sched::sched_switch)]
fn event() {}

#[fentry(bpf_fentry_test1)]
fn entry() {}

#[fentry_multi]
fn entries() {}

#[fmod_ret(bpf_modify_return_test)]
fn modify() -> i32 {
    0
}

#[kprobe(bpf_fentry_test1)]
fn probe() {}

#[kretprobe_multi]
fn returns() {}

#[kprobe_session]
fn session(ctx: Context<KProbeSession>) -> Verdict<KProbeSession> {
    ctx.follow()
}

#[uretprobe]
fn leave() {}

#[uprobe_multi]
fn sites() {}

#[perf_event]
fn sample() {}

#[iter(task)]
fn tasks(_task: KernelPtr<u8>) {}

#[iter(bpf_map_elem)]
fn elements() {}

#[cgroup_sock_create]
fn upper(ctx: Context<CgroupSock>) -> Verdict<CgroupSock> {
    ctx.allow()
}

#[cgroup_sock_create]
fn lower(ctx: Context<CgroupSock>) -> Verdict<CgroupSock> {
    ctx.allow()
}

#[lsm_cgroup(socket_bind)]
fn bind(ctx: Context<LsmCgroup>) -> Verdict<LsmCgroup> {
    ctx.allow()
}

#[xdp]
fn frames(ctx: Context<Xdp>) -> Verdict<Xdp> {
    ctx.pass()
}

#[tcx_ingress]
fn first(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    ctx.pass()
}

#[tcx_ingress]
fn second(ctx: Context<TcxIngress>) -> Verdict<TcxIngress> {
    ctx.pass()
}

#[netkit_peer]
fn peer(ctx: Context<Netkit>) -> Verdict<Netkit> {
    ctx.pass()
}

#[netfilter]
fn filter(ctx: Context<Netfilter>) -> Verdict<Netfilter> {
    ctx.pass()
}

#[sk_lookup]
fn lookup(ctx: Context<SocketLookup>) -> Verdict<SocketLookup> {
    ctx.pass()
}

#[sk_msg]
fn message(ctx: Context<SocketSend>) -> Verdict<SocketSend> {
    ctx.pass()
}
