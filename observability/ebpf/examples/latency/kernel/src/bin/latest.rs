//! Use what Linux 7.4 added: callbacks after RCU, a way out of nested calls,
//! TCP for a cgroup, and new kernel functions and hooks.

#![no_std]
#![no_main]

use core::ffi::{c_char, c_void};
use core::ptr::NonNull;

use rsl_ebpf::producer::context::{Context, StructOps};
use rsl_ebpf::producer::maps::Slot;
use rsl_ebpf::producer::{
    Arena, Array, Cgroup, Global, KernelPtr, Long, catch, field, global, kernel_enum, lsm, map,
    output, raw, rcu, struct_ops, syscall, unwind,
};
use rsl_ebpf::{Plain, RcuCallback, Stream};

#[path = "../level.rs"]
mod level;
#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};
use level::socket_level;
use notes::note;

rsl_ebpf::object!(license: "GPL");

type Any = *mut c_void;
type Task = KernelPtr<u8>;

/// `struct bpf_iter_scx_dsq`.
type Walk = [u64; 6];

unsafe extern "C" {
    fn bpf_tcp_ops_set_flags(socket: KernelPtr<u8>, enable: u32, disable: u32) -> i32;
    fn bpf_tcp_ops_set_rcvlowat(socket: KernelPtr<u8>, bytes: i32) -> i32;
    fn tcp_tso_autosize(socket: KernelPtr<u8>, segment: u32, least: i32) -> u32;

    fn bpf_copy_from_user_mm(to: Any, size: u32, from: *const c_void, mm: Any, flags: u64) -> i32;
    fn bpf_copy_from_user_mm_str(
        to: Any,
        size: u32,
        from: *const c_void,
        mm: Any,
        flags: u64,
    ) -> i32;
    fn bpf_inode_init_xattr(
        list: Any,
        count: Any,
        name: *const c_char,
        value: *const c_void,
    ) -> i32;

    fn bpf_ksock_create(options: *const [u8; 4], size: u32, error: *mut i32) -> Any;
    fn bpf_ksock_sendto(
        socket: Any,
        data: *const c_void,
        size: u32,
        address: *const [u32; 7],
        length: u32,
    ) -> i32;
    fn bpf_ksock_release(socket: Any);

    fn bpf_get_mem_cgroup(group: Any) -> Any;
    fn bpf_put_mem_cgroup(group: Any);
    fn bpf_proactive_reclaim(group: Any, size: u64, swappiness: i32) -> i64;

    fn scx_bpf_create_dsq(queue: u64, node: i32) -> i32;
    fn scx_bpf_dsq_insert___v2(task: Task, queue: u64, slice: u64, flags: u64) -> bool;
    fn scx_bpf_dsq_move_to_local(queue: u64) -> bool;
    fn bpf_iter_scx_dsq_new(walk: *mut Walk, queue: u64, flags: u64) -> i32;
    fn bpf_iter_scx_dsq_next(walk: *mut Walk) -> *mut c_void;
    fn bpf_iter_scx_dsq_destroy(walk: *mut Walk);
    fn scx_bpf_dsq_reenq_task(walk: *mut Walk, task: *mut c_void) -> bool;
    fn scx_bpf_task_set_lazy_resched(task: Task, lazy: bool) -> bool;
    fn scx_bpf_cgroup_nr_cpus(group: Any) -> u32;
    fn scx_bpf_cid_node(cid: i32) -> i32;
}

/// Write to the stream that the host waits for.
#[syscall]
fn speaks() {
    output!(Stream::Output, "from the program\n");
}

// Callbacks after RCU.

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Parked {
    turns: u64,

    after: RcuCallback,
}

#[map]
static PARKED: Array<Parked> = Array::new(2);

/// Ask for a callback that asks for itself twice more.
#[syscall]
fn waits() {
    done(0, wait());
}

#[inline(always)]
fn wait() -> Checked {
    let first = some!(PARKED.slot(0)).parts();
    // No callback comes before the closure ends.
    let (asked, again) = rcu(|| {
        (
            first.after.call(&PARKED, turn),
            first.after.call(&PARKED, turn),
        )
    });
    good!(asked);
    check!(again == Err(-16));
    let second = some!(PARKED.slot(1)).parts();
    good!(second.after.call_after_sleepers(&PARKED, |_, key, slot| {
        slot.parts().turns.set(9);
        note(2, key.into());
    }));
    Ok(())
}

fn turn(entries: &'static Array<Parked>, key: u32, slot: Slot<Parked>) {
    let parked = slot.parts();
    let turns = parked.turns.get() + 1;
    parked.turns.set(turns);
    if turns < 3 && parked.after.call(entries, turn).is_err() {
        return note(1, u64::MAX);
    }
    note(1, turns << 8 | u64::from(key));
}

/// How far the program below goes.
#[global]
static DEPTH: Global<u64> = Global::new(0);

/// Leave a closure early or not, as the host says.
#[syscall]
fn leaves() -> i32 {
    let depth = DEPTH.get();
    let mut seen = 0;
    let result = catch(|| {
        seen = 1;
        descend(depth) + 1
    });
    let answer = match result {
        Ok(value) => value as u32 | seen << 16,
        Err(value) => value as u32 | seen << 16 | 1 << 24,
    };
    answer.cast_signed()
}

#[inline(always)]
fn descend(depth: u64) -> u64 {
    if depth > 5 {
        // SAFETY: Nothing in the closure has a destructor.
        unsafe { unwind(depth * 2) }
    }
    depth
}

// TCP for the members of a cgroup.

// `BPF_TCP_OPS_FLAG_*`, which the kernel's types do not name.
const RTT: u32 = 1;
const PARSE_ALL: u32 = 2;
const WRITE: u32 = 8;
const QUEUE: u32 = 16;

/// Kind of the option that the programs exchange. Nobody else uses it.
const KIND: u8 = 200;

#[struct_ops]
static WATCH: bpf_tcp_ops = bpf_tcp_ops {
    timeout_init: patience,
    rwnd_init: room,
    active_established: called,
    passive_established: answered,
    rto: late,
    rtt: travelled,
    set_state: state,
    retrans: repeated,
    connect: calling,
    listen: listening,
    parse_hdr: reading,
    hdr_opt_len: measuring,
    write_hdr_opt: writing,
    enqueue_rcvq: arrived,
    dequeue_rcvq: taken,
};

/// Asked before or after the other one.
#[struct_ops]
static HASTE: bpf_tcp_ops = bpf_tcp_ops {
    timeout_init: hurry,
};

/// In place of `HASTE`.
#[struct_ops]
static LEISURE: bpf_tcp_ops = bpf_tcp_ops {
    timeout_init: dawdle,
};

/// What the programs before this one chose. Zero if there are none.
#[inline(always)]
fn chosen() -> i32 {
    // SAFETY: The helper has no arguments.
    unsafe { raw::get_retval() as i32 }
}

#[struct_ops]
fn patience(_ctx: Context<StructOps>, _socket: KernelPtr<u8>, _request: KernelPtr<u8>) -> i32 {
    let chosen = chosen();
    note(3, chosen.cast_unsigned().into());
    chosen
}

#[struct_ops]
fn hurry(_ctx: Context<StructOps>, _socket: KernelPtr<u8>, _request: KernelPtr<u8>) -> i32 {
    note(4, chosen().cast_unsigned().into());
    50
}

#[struct_ops]
fn dawdle(_ctx: Context<StructOps>, _socket: KernelPtr<u8>, _request: KernelPtr<u8>) -> i32 {
    60
}

/// Ten segments may come at first.
#[struct_ops]
fn room(_ctx: Context<StructOps>, _socket: KernelPtr<u8>, _request: KernelPtr<u8>) -> i32 {
    note(5, chosen().cast_unsigned().into());
    10
}

#[inline(always)]
fn enable(socket: KernelPtr<u8>, flags: u32) -> Checked {
    // SAFETY: Linux passes a socket of TCP.
    let code = unsafe { bpf_tcp_ops_set_flags(socket, flags, 0) };
    if code == 0 {
        Ok(())
    } else {
        Err(u64::from(code.cast_unsigned()) << 32 | u64::from(line!()))
    }
}

#[struct_ops]
fn calling(_ctx: Context<StructOps>, socket: KernelPtr<u8>) {
    done(6, enable(socket, RTT | PARSE_ALL | WRITE));
}

#[struct_ops]
fn listening(_ctx: Context<StructOps>, socket: KernelPtr<u8>) {
    done(7, enable(socket, PARSE_ALL | WRITE));
}

/// Set an option of the socket, which the host reads.
#[struct_ops]
fn called(_ctx: Context<StructOps>, socket: KernelPtr<u8>, _packet: KernelPtr<u8>) {
    done(8, adjust(socket));
}

#[inline(always)]
fn adjust(socket: KernelPtr<u8>) -> Checked {
    const SO_PRIORITY: i32 = 12;
    let (level, name) = (socket_level(), SO_PRIORITY);
    let socket = socket.address() as Any;
    let (mut priority, mut read) = (5i32, 0i32);

    // SAFETY: Linux passes a locked socket, and both values have four bytes.
    unsafe {
        good!(status(raw::setsockopt(
            socket,
            level,
            name,
            (&raw mut priority).cast(),
            4
        )));
        good!(status(raw::getsockopt(
            socket,
            level,
            name,
            (&raw mut read).cast(),
            4
        )));
        check!((&raw const read).read_volatile() == 5);
    }
    Ok(())
}

#[inline(always)]
fn status(code: i64) -> Result<(), i64> {
    if code < 0 { Err(code) } else { Ok(()) }
}

#[struct_ops]
fn answered(_ctx: Context<StructOps>, socket: KernelPtr<u8>, packet: KernelPtr<u8>) {
    let checked = if packet.address() == 0 {
        Err(line!().into())
    } else {
        enable(socket, QUEUE)
    };
    done(9, checked);
}

#[struct_ops]
fn late(_ctx: Context<StructOps>, _socket: KernelPtr<u8>) {
    note(10, 0);
}

#[struct_ops]
fn travelled(_ctx: Context<StructOps>, _socket: KernelPtr<u8>, measured: i64, _smoothed: u32) {
    note(11, u64::from(measured < 0));
}

#[struct_ops]
fn state(_ctx: Context<StructOps>, _socket: KernelPtr<u8>, state: i32) {
    // TCP_ESTABLISHED.
    note(
        if state == 1 { 12 } else { 13 },
        state.cast_unsigned().into(),
    );
}

#[struct_ops]
fn repeated(_ctx: Context<StructOps>, _socket: KernelPtr<u8>, _packet: KernelPtr<u8>, error: i32) {
    note(14, error.cast_unsigned().into());
}

#[struct_ops]
fn reading(ctx: Context<StructOps>, _socket: KernelPtr<u8>, _packet: KernelPtr<u8>) {
    if let Ok(option) = ctx.header_option::<4>(KIND) {
        note(15, u32::from_be_bytes(option).into());
    }
}

#[struct_ops]
fn measuring(ctx: Context<StructOps>) {
    done(16, reserve(&ctx));
}

#[inline(always)]
fn reserve(ctx: &Context<StructOps>) -> Checked {
    check!(ctx.reserve_option(1) == Err(-22));
    check!(ctx.reserve_option(100) == Err(-28));

    // Twice what the program below needs, for its second attempt.
    good!(ctx.reserve_option(8));
    Ok(())
}

#[struct_ops]
fn writing(ctx: Context<StructOps>) {
    done(17, write(&ctx));
}

#[inline(always)]
fn write(ctx: &Context<StructOps>) -> Checked {
    good!(ctx.store_option(&[KIND, 4, 0xab, 0xcd]));

    // Each option comes once.
    check!(ctx.store_option(&[KIND, 4, 1, 2]) == Err(-17));
    check!(good!(ctx.header_option::<4>(KIND)) == [KIND, 4, 0xab, 0xcd]);
    Ok(())
}

/// Let the reader sleep until eight bytes are there.
#[struct_ops]
fn arrived(_ctx: Context<StructOps>, socket: KernelPtr<u8>, _packet: KernelPtr<u8>) {
    // SAFETY: Linux passes a locked socket.
    let code = unsafe { bpf_tcp_ops_set_rcvlowat(socket, 8) };
    note(18, code.cast_unsigned().into());
}

#[struct_ops]
fn taken(_ctx: Context<StructOps>, socket: KernelPtr<u8>) {
    // SAFETY: As above.
    let code = unsafe { bpf_tcp_ops_set_rcvlowat(socket, 8) };
    note(19, code.cast_unsigned().into());
}

// Congestion control that sends as many segments at once as Linux would.

#[struct_ops]
static SIZED: tcp_congestion_ops = tcp_congestion_ops {
    ssthresh: threshold,
    undo_cwnd: window,
    cong_avoid: keep,
    tso_segs: segments,
    name: "rsl_sized",
};

#[struct_ops]
fn threshold(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    (socket.load(field!(tcp_sock.snd_cwnd: u32)) / 2).max(2)
}

#[struct_ops]
fn window(_ctx: Context<StructOps>, socket: KernelPtr<u8>) -> u32 {
    socket.load(field!(tcp_sock.snd_cwnd: u32))
}

#[struct_ops]
fn keep(_ctx: Context<StructOps>, _socket: KernelPtr<u8>, _ack: u32, _acked: u32) {}

#[struct_ops]
fn segments(_ctx: Context<StructOps>, socket: KernelPtr<u8>, segment: u32) -> u32 {
    // SAFETY: Linux passes the socket.
    let (count, least) = unsafe {
        (
            tcp_tso_autosize(socket, segment, 2),
            tcp_tso_autosize(socket, 0, 3),
        )
    };
    note(20, u64::from(count < 2 || least != 3));
    count
}

// Hooks of the kernel's security modules.

/// `CLONE_NEWUTS`, the kind of namespace that the host makes.
const NAMES: u32 = 0x0400_0000;

#[inline(always)]
fn names(namespace: KernelPtr<u8>) -> bool {
    namespace.load(field!(ns_common.ns_type: u32)) == NAMES
}

#[lsm(namespace_init)]
fn made(namespace: KernelPtr<u8>, previous: i32) -> i32 {
    if names(namespace) {
        note(21, 0);
    }
    previous
}

#[lsm(namespace_install)]
fn entered(_set: KernelPtr<u8>, namespace: KernelPtr<u8>, previous: i32) -> i32 {
    if names(namespace) {
        note(22, 0);
    }
    previous
}

#[lsm(namespace_free)]
fn freed(namespace: KernelPtr<u8>) {
    if names(namespace) {
        note(23, 0);
    }
}

#[map]
static LABEL: Array<u64> = Array::new(1);

/// Give each new file a label before anybody can see it.
#[lsm(inode_init_security)]
fn labelled(
    _file: KernelPtr<u8>,
    _directory: KernelPtr<u8>,
    _name: KernelPtr<u8>,
    list: KernelPtr<u8>,
    count: KernelPtr<i32>,
) -> i32 {
    if list.address() != 0 {
        done(24, label(list.address() as Any, count.address() as Any));
    }
    0
}

#[inline(always)]
fn label(list: Any, count: Any) -> Checked {
    let slot = some!(LABEL.slot(0));
    slot.set(u64::from_ne_bytes(*b"from bpf"));

    // SAFETY: Linux passes both for this function.
    let (right, wrong) = good!(slot.bytes(|view| unsafe {
        let view = view.as_ptr();
        Ok((
            bpf_inode_init_xattr(list, count, c"security.bpf.rsl".as_ptr(), view),
            bpf_inode_init_xattr(list, count, c"user.rsl".as_ptr(), view),
        ))
    }));
    good!(status(right.into()));
    check!(wrong < 0);
    Ok(())
}

/// Read the name of a program from its new memory before it starts.
#[lsm(bprm_check_security, sleepable)]
fn starts(start: KernelPtr<u8>, previous: i32) -> i32 {
    done(25, name(start));
    previous
}

#[inline(always)]
fn name(start: KernelPtr<u8>) -> Checked {
    let memory = start.load(field!(linux_binprm.mm: KernelPtr<u8>));
    let from = start.load(field!(linux_binprm.exec: Long)).get() as *const c_void;
    let mut text = [0u64; 2];
    let to: Any = (&raw mut text).cast();
    let memory = some!(NonNull::new(memory.address() as Any)).as_ptr();

    // SAFETY: The buffer has 16 bytes, and Linux holds the memory.
    unsafe {
        check!(bpf_copy_from_user_mm_str(to, 16, from, memory, 1) == 6);
        let read = (&raw const text[0]).read_volatile();
        check!(read == u64::from_ne_bytes(*b"/init\0\0\0"));
        text = [0; 2];
        check!(bpf_copy_from_user_mm(to, 6, from, memory, 0) == 0);
        let read = (&raw const text[0]).read_volatile();
        check!(read == u64::from_ne_bytes(*b"/init\0\0\0"));
        check!(bpf_copy_from_user_mm(to, 6, from, memory, 2) == -22);
    }
    Ok(())
}

// Kernel functions for programs that the host runs.

/// The port of the host's socket.
#[global]
static PORT: Global<u32> = Global::new(0);

/// Send a datagram without connecting the socket first.
#[syscall]
fn sends() {
    done(26, send());
}

#[inline(always)]
fn send() -> Checked {
    // IPv4, datagrams, UDP.
    let options = [2u8, 2, 17, 0];
    let [family, zero] = 2u16.to_ne_bytes();
    let [.., high, low] = PORT.get().to_be_bytes();
    let address = [
        u32::from_ne_bytes([family, zero, high, low]),
        u32::from_ne_bytes([127, 0, 0, 1]),
        0,
        0,
        0,
        0,
        0,
    ];
    let mut error = 0i32;
    let mut text = u64::from_ne_bytes(*b"kernel\0\0");

    // SAFETY: The sizes are right, and the reference is released once.
    let sent = unsafe {
        let socket = bpf_ksock_create(&raw const options, 4, &raw mut error);
        let socket = some!(NonNull::new(socket)).as_ptr();
        let sent = bpf_ksock_sendto(socket, (&raw mut text).cast(), 6, &raw const address, 28);
        bpf_ksock_release(socket);
        sent
    };
    check!(sent == 6);
    Ok(())
}

/// Ask Linux to take memory from the host's cgroup.
#[syscall]
fn reclaims() {
    done(27, reclaim());
}

#[inline(always)]
fn reclaim() -> Checked {
    // SAFETY: The reference is released once.
    let (wrong, taken) = unsafe {
        let group = some!(Cgroup::from_id(raw::get_current_cgroup_id()));
        let memory = bpf_get_mem_cgroup(group.pointer().address() as Any);
        let memory = some!(NonNull::new(memory)).as_ptr();
        let wrong = bpf_proactive_reclaim(memory, 1 << 20, 1000);
        let taken = bpf_proactive_reclaim(memory, 1 << 20, -1);
        bpf_put_mem_cgroup(memory);
        (wrong, taken)
    };
    check!(wrong == -22);
    good!(status(taken));
    note(28, taken.cast_unsigned());
    Ok(())
}

/// Count the processors of the host's cgroup.
#[syscall]
fn processors() {
    // SAFETY: The helper has no arguments, and the group stays while it is
    // used.
    let count = unsafe {
        Cgroup::from_id(raw::get_current_cgroup_id())
            .map(|group| scx_bpf_cgroup_nr_cpus(group.pointer().address() as Any))
    };
    note(29, count.unwrap_or(0).into());
}

// A scheduler that takes tasks in the order in which they come, and lets them
// go on until they return to user space.

const TURNS: u64 = 1;

const MILLISECOND: u64 = 1_000_000;

#[struct_ops]
static LAZY: sched_ext_ops = sched_ext_ops {
    init: prepare,
    enqueue,
    dispatch,
    cgroup_init: joined,
    exit: ended,
    flags: 512, // SCX_OPS_LAZY_RESCHED
    timeout_ms: 5000,
    name: "rsl_lazy",
};

#[struct_ops(sleepable)]
fn prepare() -> i32 {
    // SAFETY: No other queue has this number.
    unsafe { scx_bpf_create_dsq(TURNS, -1) }
}

#[struct_ops(sleepable)]
fn joined(_ctx: Context<StructOps>, group: KernelPtr<u8>, _arguments: KernelPtr<u8>) -> i32 {
    // SAFETY: Linux holds the group.
    let count = unsafe { scx_bpf_cgroup_nr_cpus(group.address() as Any) };
    note(30, count.into());
    0
}

#[struct_ops]
fn enqueue(_ctx: Context<StructOps>, task: Task, flags: u64) {
    if flags & kernel_enum!(scx_enq_flags::SCX_ENQ_REENQ).cast_unsigned() != 0 {
        note(31, 0);
    }

    // SAFETY: This is the task that the scheduler was asked to queue.
    unsafe {
        let set = scx_bpf_task_set_lazy_resched(task, true);
        note(32, u64::from(!set));
        scx_bpf_dsq_insert___v2(task, TURNS, 2 * MILLISECOND, flags);
    }
}

#[struct_ops]
fn dispatch(_ctx: Context<StructOps>, _cpu: i32, _previous: Task) {
    // SAFETY: Linux asks for work for this processor.
    unsafe { scx_bpf_dsq_move_to_local(TURNS) };
}

#[struct_ops]
fn ended(_ctx: Context<StructOps>, info: KernelPtr<u8>) {
    note(33, info.load(field!(scx_exit_info.kind: u32)).into());
}

/// Let the scheduler place the first task of the queue again. The host
/// associates this with the scheduler that runs.
#[syscall]
fn again() {
    let mut walk: Walk = [0; 6];
    let walk = &raw mut walk;
    let marked = rcu(|| {
        let mut marked = false;

        // SAFETY: The walk ends once, and the task comes from it.
        unsafe {
            if bpf_iter_scx_dsq_new(walk, TURNS, 0) == 0 {
                let task = bpf_iter_scx_dsq_next(walk);
                if !task.is_null() {
                    marked = scx_bpf_dsq_reenq_task(walk, task);
                }
            }
            bpf_iter_scx_dsq_destroy(walk);
        }
        marked
    });
    if marked {
        note(34, 0);
    }
}

/// A scheduler that counts processors in the kernel's own order.
#[struct_ops]
static ORDERED: sched_ext_ops_cid = sched_ext_ops_cid {
    init: look,
    exit: closed,
    timeout_ms: 5000,
    name: "rsl_places",
};

/// Such a scheduler needs an arena, in which Linux keeps its own sets too.
#[map]
static SETS: Arena<u64> = Arena::new(64);

#[struct_ops(sleepable)]
fn look() -> i32 {
    SETS.root().set(1);

    // SAFETY: There is a processor with this number. A wrong one would end the
    // scheduler.
    let node = unsafe { scx_bpf_cid_node(0) };
    note(35, node.cast_unsigned().into());
    0
}

#[struct_ops]
fn closed(_ctx: Context<StructOps>, info: KernelPtr<u8>) {
    note(36, info.load(field!(scx_exit_info.kind: u32)).into());
}
