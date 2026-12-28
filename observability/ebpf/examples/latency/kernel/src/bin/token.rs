//! Programs that a process in a user namespace loads with a token, and one
//! of a kind that its token does not allow.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{Context, StructOps, Verdict, Xdp};
use rsl_ebpf::producer::{
    Array, ArrayOfMaps, HashMap, KernelPtr, TaskStorage, field, kprobe, kprobe_multi, map, raw_tp,
    struct_ops, xdp,
};
use rsl_ebpf::{List, ListNode, Owned, Plain, SpinLock, Timer};

#[path = "../notes.rs"]
mod notes;

use notes::note;

rsl_ebpf::object!(license: "GPL");

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Session {
    packets: u64,

    idle: Timer,
}

/// Linux tells where the timer is only through the types of the map.
#[map]
static SESSIONS: HashMap<u32, Session> = HashMap::new(4);

#[map]
static THREADS: TaskStorage<u64> = TaskStorage::new();

#[derive(Clone, Copy, Default, Plain)]
#[repr(C)]
struct Job {
    node: ListNode,

    number: u64,
}

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Jobs {
    list: List<Job>,

    lock: SpinLock,

    count: u32,
}

/// Works only with programs that have the very same types.
#[map]
static JOBS: Array<Jobs> = Array::new(1);

#[map]
static SHARDS: ArrayOfMaps<HashMap<u32, u64>> = ArrayOfMaps::new(2, HashMap::new(4));

#[xdp]
fn count(ctx: Context<Xdp>) -> Verdict<Xdp> {
    note(0, 1);
    ctx.pass()
}

/// Put one more job into the pinned list, unless there is a session.
#[inline(always)]
fn queue() -> Option<()> {
    if SESSIONS.slot(&0).is_some() {
        return None;
    }
    let jobs = JOBS.slot(0)?.parts();
    let job = Owned::new(&Job {
        number: 1,
        ..Job::default()
    })?;
    jobs.lock
        .with(|| {
            jobs.count.add(1);
            jobs.list.push_back(job)
        })
        .ok()
}

/// Uses the maps that the host pins.
#[xdp]
fn session(ctx: Context<Xdp>) -> Verdict<Xdp> {
    note(2, queue().is_some().into());
    ctx.pass()
}

#[struct_ops]
static FIXED: tcp_congestion_ops = tcp_congestion_ops {
    ssthresh: threshold,
    undo_cwnd: window,
    cong_avoid: avoid,
    name: "rsl_token",
};

#[struct_ops]
fn threshold(_ctx: Context<StructOps>, _socket: KernelPtr<u8>) -> u32 {
    2
}

#[struct_ops]
fn window(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    socket.load(field!(tcp_sock.snd_cwnd: u32))
}

#[struct_ops]
fn avoid(_ctx: Context<StructOps>, _socket: KernelPtr<u8>, _ack: u32, _acked: u32) {
    note(1, 1);
}

#[kprobe_multi]
fn probes() {
    note(3, 1);
}

#[kprobe]
fn probe() {}

#[raw_tp(sys_enter)]
fn everywhere() {}
