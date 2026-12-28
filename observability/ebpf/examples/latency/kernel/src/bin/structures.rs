//! Extend the kernel with structures of functions: congestion control, a CPU
//! scheduler, a packet queue, and hooks of io_uring, HID and SMC.

#![no_std]
#![no_main]

use rsl_ebpf::producer::context::{Context, StructOps};
use rsl_ebpf::producer::{
    Arena, KernelPtr, field, kernel_enum, kernel_has, map, struct_ops, syscall,
};
use rsl_ebpf::{ArenaPtr, Plain};

#[path = "../notes.rs"]
mod notes;

use notes::note;

rsl_ebpf::object!(license: "GPL");

unsafe extern "C" {
    fn scx_bpf_dsq_insert(task: KernelPtr<u8>, queue: u64, slice: u64, flags: u64);
    fn scx_bpf_exit_bstr(code: i64, format: *const u8, data: *const u64, size: u32);
    fn hid_bpf_get_data(context: KernelPtr<u8>, offset: u32, size: usize) -> *mut u8;
    fn bpf_qdisc_skb_drop(packet: KernelPtr<u8>, list: KernelPtr<u8>);
}

// Two congestion algorithms that differ in one function.

#[struct_ops]
static SEVEN: tcp_congestion_ops = tcp_congestion_ops {
    ssthresh: threshold,
    undo_cwnd: window,
    cong_avoid: seven,
    name: "rsl_fixed",
    flags: 1,
};

#[struct_ops]
static NINE: tcp_congestion_ops = tcp_congestion_ops {
    ssthresh: threshold,
    undo_cwnd: window,
    cong_avoid: nine,
    name: "rsl_fixed",
};

#[struct_ops]
static OTHER: tcp_congestion_ops = tcp_congestion_ops {
    ssthresh: threshold,
    undo_cwnd: window,
    cong_avoid: nine,
    name: "rsl_other",
};

/// Not something that Linux can hold.
#[struct_ops]
static WIDE: tcp_congestion_ops = tcp_congestion_ops {
    cong_avoid: nine,
    flags: 1u64 << 32,
};

/// Without the functions that Linux requires.
#[struct_ops]
static PARTIAL: tcp_congestion_ops = tcp_congestion_ops {
    cong_avoid: unused,
    name: "rsl_partial",
};

#[struct_ops]
fn unused(_ctx: Context<StructOps>) {}

#[struct_ops]
fn threshold(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    (socket.load(field!(tcp_sock.snd_cwnd: u32)) / 2).max(2)
}

#[struct_ops]
fn window(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    socket.load(field!(tcp_sock.snd_cwnd: u32))
}

#[struct_ops]
fn seven(_ctx: Context<StructOps>, socket: KernelPtr<u8>, _ack: u32, _acked: u32) {
    // SAFETY: Linux lets congestion control choose the window.
    unsafe { socket.store(field!(tcp_sock.snd_cwnd: u32), 7) };
    note(0, 7);
}

#[struct_ops]
fn nine(_ctx: Context<StructOps>, socket: KernelPtr<u8>, _ack: u32, _acked: u32) {
    // SAFETY: As above.
    unsafe { socket.store(field!(tcp_sock.snd_cwnd: u32), 9) };
    note(1, 9);
}

// A scheduler that takes tasks in the order in which they come.

#[struct_ops]
static FIFO: sched_ext_ops = sched_ext_ops {
    init: start,
    enqueue,
    stopping,
    exit: stopped,
    timeout_ms: 5000,
    name: "rsl_fifo",
};

/// A scheduler that counts CPUs in the kernel's own order. It has to use an
/// arena, where Linux puts the sets of CPUs that it passes on.
#[struct_ops]
static ORDERED: sched_ext_ops_cid = sched_ext_ops_cid {
    enqueue: append,
    set_cmask: allowed,
    exit: ended,
    timeout_ms: 5000,
    name: "rsl_ordered",
};

/// Linux refuses it, since `start` serves the other kind of scheduler.
#[struct_ops]
static MIXED: sched_ext_ops_cid = sched_ext_ops_cid {
    init: start,
    name: "rsl_mixed",
};

/// Start of the kernel's `scx_cmask`, for up to 64 CPUs.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Cpus {
    first: u32,
    count: u32,
    words: u32,
    unused: u32,
    bits: u64,
}

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Affinity {
    /// The set that Linux passed last.
    latest: ArenaPtr<Cpus>,

    /// Its bits at that time.
    bits: u64,

    /// The task that it is for.
    thread: u64,
}

#[map]
static SETS: Arena<Affinity> = Arena::new(64);

#[struct_ops]
fn append(_ctx: Context<StructOps>, task: KernelPtr<u8>, flags: u64) {
    queue(task, flags);
    note(17, 1);
}

#[struct_ops]
fn ended(_ctx: Context<StructOps>, info: KernelPtr<u8>) {
    note(18, info.load(field!(scx_exit_info.kind: u32)).into());
}

/// Linux changes the CPUs that a task may use.
#[struct_ops]
fn allowed(_ctx: Context<StructOps>, task: KernelPtr<u8>, cpus: ArenaPtr<Cpus>) {
    let thread = task.load(field!(task_struct.pid: u32));
    let root = SETS.root().parts();
    if u64::from(thread) == root.thread.get()
        && let Some(set) = SETS.slot(cpus)
    {
        root.latest.set(cpus);
        root.bits.set(set.parts().bits.get());
        note(16, 1);
    }
}

/// Never registered.
#[struct_ops]
static IDLE: sched_ext_ops = sched_ext_ops { name: "rsl_idle" };

#[struct_ops(sleepable)]
fn start() -> i32 {
    note(2, 1);
    0
}

#[struct_ops]
fn enqueue(_ctx: Context<StructOps>, task: KernelPtr<u8>, flags: u64) {
    queue(task, flags);
    note(3, 1);
}

/// Let the first CPU that is free run this task.
#[inline(always)]
fn queue(task: KernelPtr<u8>, flags: u64) {
    let queue = kernel_enum!(scx_dsq_id_flags::SCX_DSQ_GLOBAL).cast_unsigned();
    let slice = kernel_enum!(scx_public_consts::SCX_SLICE_DFL).cast_unsigned();

    // SAFETY: This is the task that the scheduler was asked to queue.
    unsafe { scx_bpf_dsq_insert(task, queue, slice, flags) };
}

/// A task leaves its CPU, whether it can continue or not.
#[struct_ops]
fn stopping(_ctx: Context<StructOps>, _task: KernelPtr<u8>, runnable: bool) {
    note(if runnable { 4 } else { 5 }, 1);
}

#[struct_ops]
fn stopped(_ctx: Context<StructOps>, info: KernelPtr<u8>) {
    note(6, info.load(field!(scx_exit_info.exit_code: u64)));
    note(7, info.load(field!(scx_exit_info.kind: u32)).into());
}

#[inline(always)]
fn stop(code: i64) {
    let format = *b"stop\0\0\0\0";
    let nothing = 0u64;

    // SAFETY: The text is terminated and names no values.
    unsafe { scx_bpf_exit_bstr(code, format.as_ptr(), &raw const nothing, 0) };
}

/// The host associates this with a scheduler that does not run.
#[syscall]
fn stop_idle() {
    stop(1);
}

/// The host associates this with the scheduler that runs.
#[syscall]
fn stop_running() {
    stop(42);
}

// A queue that keeps no packet.

#[struct_ops]
static HOLE: Qdisc_ops = Qdisc_ops {
    enqueue: refuse,
    dequeue: nothing,
    init: prepare,
    reset,
    destroy,
    id: "rsl_hole",
};

#[struct_ops]
fn refuse(
    _ctx: Context<StructOps>,
    packet: KernelPtr<u8>,
    _queue: KernelPtr<u8>,
    list: KernelPtr<u8>,
) -> i32 {
    note(8, packet.load(field!(sk_buff.len: u32)).into());

    // SAFETY: The packet belongs to this function, which gives it back here.
    unsafe { bpf_qdisc_skb_drop(packet, list) };
    1
}

#[struct_ops]
fn nothing() -> KernelPtr<u8> {
    KernelPtr::from_address(0)
}

#[struct_ops]
fn prepare() -> i32 {
    note(9, 1);
    0
}

#[struct_ops]
fn reset() {}

#[struct_ops]
fn destroy() {
    note(10, 1);
}

// A step of io_uring's loop. The host sets the ring.

#[struct_ops]
static LOOP: io_uring_bpf_ops = io_uring_bpf_ops { loop_step: step };

/// Go around once, then return to the application.
#[struct_ops]
fn step(_ctx: Context<StructOps>, _ring: KernelPtr<u8>, settings: KernelPtr<u8>) -> i32 {
    let position = field!(iou_loop_params.cq_wait_idx: u32);
    let again = settings.load(position) != u32::MAX;

    // SAFETY: Linux lets this function choose for how many results it waits.
    unsafe { settings.store(position, u32::MAX) };
    note(11, again.into());
    i32::from(!again)
}

// Hooks of an input device. The host sets its number.

#[struct_ops]
static DEVICE: hid_bpf_ops = hid_bpf_ops {
    hid_device_event: event,
    hid_rdesc_fixup: describe,
};

#[struct_ops]
fn event(_ctx: Context<StructOps>, device: KernelPtr<u8>, _kind: u32, _source: u64) -> i32 {
    if !kernel_has!(fn hid_bpf_get_data) {
        return 0;
    }

    // SAFETY: The function returns this many bytes, or null.
    let data = unsafe { hid_bpf_get_data(device, 0, 4).cast::<[u8; 4]>().as_ref() };
    if let Some(data) = data {
        note(12, u32::from_be_bytes(*data).into());
    }
    0
}

#[struct_ops(sleepable)]
fn describe(_ctx: Context<StructOps>, device: KernelPtr<u8>) -> i32 {
    if !kernel_has!(hid_bpf_ctx.hid) || !kernel_has!(hid_device.product) {
        return 0;
    }
    let device = device.load(field!(hid_bpf_ctx.hid: KernelPtr<u8>));
    note(13, device.load(field!(hid_device.product: u32)).into());
    0
}

// Handshakes of SMC, which only a module defines.

#[struct_ops]
static HANDSHAKE: smc_hs_ctrl = smc_hs_ctrl {
    syn_option: offer,
    synack_option: accept,
    name: "rsl_smc",
};

#[struct_ops]
fn offer() -> i32 {
    note(14, 1);
    1
}

#[struct_ops]
fn accept() -> i32 {
    note(15, 1);
    1
}
