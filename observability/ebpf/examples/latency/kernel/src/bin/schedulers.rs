//! Schedule the guest's tasks with the kernel functions that Linux has for
//! schedulers, and check what each one returns.

#![no_std]
#![no_main]

use core::ffi::{c_char, c_void};
use core::mem::offset_of;

use rsl_ebpf::producer::context::{Context, StructOps};
use rsl_ebpf::producer::{
    Arena, KernelPtr, PerCpuArray, field, kernel_enum, map, per_cpu, struct_ops, syscall,
};
use rsl_ebpf::{ArenaPtr, Plain};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[allow(unused_macros)]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};
use notes::note;

rsl_ebpf::object!(license: "GPL");

type Task = KernelPtr<u8>;
type Mask = *const c_void;

/// `struct scx_bpf_select_cpu_and_args`.
#[repr(C)]
struct Choice {
    previous: i64,
    wake: u64,
    flags: u64,
}

/// `struct scx_bpf_dsq_insert_vtime_args`.
#[repr(C)]
struct Insertion {
    queue: u64,
    slice: u64,
    time: u64,
    flags: u64,
}

/// `struct bpf_iter_scx_dsq`.
type Walk = [u64; 6];

unsafe extern "C" {
    fn scx_bpf_create_dsq(queue: u64, node: i32) -> i32;
    fn scx_bpf_destroy_dsq(queue: u64);
    fn scx_bpf_dsq_nr_queued(queue: u64) -> i32;
    fn scx_bpf_dsq_insert___v2(task: Task, queue: u64, slice: u64, flags: u64) -> bool;
    fn scx_bpf_dsq_insert_vtime(task: Task, queue: u64, slice: u64, time: u64, flags: u64);
    fn __scx_bpf_dsq_insert_vtime(task: Task, insertion: *mut Insertion) -> bool;
    fn scx_bpf_dsq_move_to_local(queue: u64) -> bool;
    fn scx_bpf_dsq_move_to_local___v2(queue: u64, flags: u64) -> bool;
    fn scx_bpf_dsq_peek(queue: u64) -> Task;
    fn scx_bpf_dsq_reenq(queue: u64, flags: u64);
    fn scx_bpf_reenqueue_local() -> u32;
    fn scx_bpf_reenqueue_local___v2();
    fn scx_bpf_dispatch_nr_slots() -> u32;
    fn scx_bpf_dispatch_cancel();

    fn bpf_iter_scx_dsq_new(walk: *mut Walk, queue: u64, flags: u64) -> i32;
    fn bpf_iter_scx_dsq_next(walk: *mut Walk) -> *mut c_void;
    fn bpf_iter_scx_dsq_destroy(walk: *mut Walk);
    fn scx_bpf_dsq_move(walk: *mut Walk, task: *mut c_void, queue: u64, flags: u64) -> bool;
    fn scx_bpf_dsq_move_vtime(walk: *mut Walk, task: *mut c_void, queue: u64, flags: u64) -> bool;
    fn scx_bpf_dsq_move_set_slice(walk: *mut Walk, slice: u64);
    fn scx_bpf_dsq_move_set_vtime(walk: *mut Walk, time: u64);

    fn scx_bpf_select_cpu_dfl(task: Task, previous: i32, wake: u64, idle: *mut bool) -> i32;
    fn scx_bpf_select_cpu_and(
        task: Task,
        previous: i32,
        wake: u64,
        allowed: Task,
        flags: u64,
    ) -> i32;
    fn __scx_bpf_select_cpu_and(task: Task, allowed: Task, choice: *mut Choice) -> i32;
    fn scx_bpf_pick_idle_cpu(allowed: Task, flags: u64) -> i32;
    fn scx_bpf_pick_any_cpu(allowed: Task, flags: u64) -> i32;
    fn scx_bpf_pick_idle_cpu_node(allowed: Task, node: i32, flags: u64) -> i32;
    fn scx_bpf_pick_any_cpu_node(allowed: Task, node: i32, flags: u64) -> i32;
    fn scx_bpf_test_and_clear_cpu_idle(cpu: i32) -> bool;
    fn scx_bpf_kick_cpu(cpu: i32, flags: u64);

    fn scx_bpf_get_possible_cpumask() -> Mask;
    fn scx_bpf_get_online_cpumask() -> Mask;
    fn scx_bpf_put_cpumask(mask: Mask);
    fn scx_bpf_get_idle_cpumask() -> Mask;
    fn scx_bpf_get_idle_smtmask() -> Mask;
    fn scx_bpf_get_idle_cpumask_node(node: i32) -> Mask;
    fn scx_bpf_get_idle_smtmask_node(node: i32) -> Mask;
    fn scx_bpf_put_idle_cpumask(mask: Mask);
    fn bpf_cpumask_weight(mask: Mask) -> u32;
    fn bpf_cpumask_test_cpu(cpu: u32, mask: Mask) -> bool;

    fn scx_bpf_nr_cpu_ids() -> u32;
    fn scx_bpf_nr_node_ids() -> u32;
    fn scx_bpf_cpu_node(cpu: i32) -> i32;
    fn scx_bpf_cpu_curr(cpu: i32) -> *mut c_void;
    fn scx_bpf_cpuperf_cap(cpu: i32) -> u32;
    fn scx_bpf_cpuperf_cur(cpu: i32) -> u32;
    fn scx_bpf_cpuperf_set(cpu: i32, share: u32);
    fn scx_bpf_locked_rq() -> *mut c_void;
    fn scx_bpf_now() -> u64;
    fn scx_bpf_events(events: *mut [i64; 21], size: usize);

    fn scx_bpf_task_running(task: Task) -> bool;
    fn scx_bpf_task_cpu(task: Task) -> i32;
    fn scx_bpf_task_cgroup(task: Task) -> *mut c_void;
    fn bpf_cgroup_release(group: *mut c_void);
    fn scx_bpf_task_set_slice(task: Task, slice: u64) -> bool;
    fn scx_bpf_task_set_dsq_vtime(task: Task, time: u64) -> bool;
    fn scx_bpf_tid_to_task(id: u64) -> Task;

    fn scx_bpf_cid_override(cids: ArenaPtr<i32>, cpus: u32, shards: ArenaPtr<i32>, count: u32);
    fn scx_bpf_nr_cids() -> u32;
    fn scx_bpf_nr_online_cids() -> u32;
    fn scx_bpf_online_cmask() -> ArenaPtr<Cpus>;
    fn scx_bpf_cid_to_cpu(cid: i32) -> i32;
    fn scx_bpf_cpu_to_cid(cpu: i32) -> i32;
    fn scx_bpf_cid_topo(cid: i32, place: *mut Place, size: usize);
    fn scx_bpf_this_cid() -> i32;
    fn scx_bpf_task_cid(task: Task) -> i32;
    fn scx_bpf_cid_curr(cid: i32) -> *mut c_void;
    fn scx_bpf_kick_cid(cid: i32, flags: u64);
    fn scx_bpf_cidperf_cap(cid: i32) -> u32;
    fn scx_bpf_cidperf_cur(cid: i32) -> u32;
    fn scx_bpf_cidperf_set(cid: i32, share: u32) -> i32;

    fn scx_bpf_sub_grant(
        group: u64,
        rights: u64,
        cids: ArenaPtr<Cpus>,
        denied: ArenaPtr<Cpus>,
    ) -> i32;
    fn scx_bpf_sub_revoke(group: u64, rights: u64, cids: ArenaPtr<Cpus>);
    fn scx_bpf_sub_caps(group: u64, rights: u64, held: ArenaPtr<Cpus>) -> i32;
    fn scx_bpf_sub_dispatch(group: u64) -> bool;
    fn scx_bpf_sub_kill_bstr(group: u64, format: *const u8, data: *const u64, size: u32) -> i32;

    fn scx_bpf_error_bstr(format: *const u8, data: *const u64, size: u32);
    fn scx_bpf_dump_bstr(format: *const u8, data: *const u64, size: u32);
    fn bpf_strstr(text: Task, part: *const c_char) -> i32;
}

/// Tasks in the order in which they came.
const TURNS: u64 = 1;

/// Tasks in the order of their virtual time.
const TIMES: u64 = 2;

/// Tasks that a processor moved out of `TURNS`.
const MOVED: u64 = 3;

/// A queue that exists only for a moment.
const SPARE: u64 = 4;

const MILLISECOND: u64 = 1_000_000;

/// Like `done` for a program that runs many times. The host finds a failure
/// in a second slot, where a later success does not replace it.
#[inline(always)]
fn each(slot: u32, checked: Checked) {
    if let Err(failure) = checked {
        note(slot + 32, failure);
    }
    done(slot, checked);
}

/// Uses every function for queues and processors.
#[struct_ops]
static WORKING: sched_ext_ops = sched_ext_ops {
    init: prepare,
    select_cpu: select,
    enqueue,
    dispatch,
    cpu_release: release,
    dump: report,
    exit: end,
    flags: 256, // SCX_OPS_TID_TO_TASK
    timeout_ms: 5000,
    name: "rsl_working",
};

#[struct_ops(sleepable)]
fn prepare() -> i32 {
    done(0, queues());
    done(1, machine());
    0
}

#[inline(always)]
fn queues() -> Checked {
    // SAFETY: No task is in the queue that goes away.
    unsafe {
        check!(scx_bpf_create_dsq(TURNS, -1) == 0);
        check!(scx_bpf_create_dsq(TIMES, -1) == 0);
        check!(scx_bpf_create_dsq(MOVED, -1) == 0);
        check!(scx_bpf_create_dsq(SPARE, -1) == 0);
        check!(scx_bpf_dsq_nr_queued(SPARE) == 0);
        scx_bpf_destroy_dsq(SPARE);
        check!(scx_bpf_dsq_nr_queued(SPARE) == -2);
    }
    Ok(())
}

#[inline(always)]
fn machine() -> Checked {
    let mut events = [-1; 21];

    // SAFETY: Each mask is given back once, and the buffer has its size.
    unsafe {
        let cpus = scx_bpf_nr_cpu_ids();
        check!(cpus >= 2 && scx_bpf_nr_node_ids() == 1);
        let possible = scx_bpf_get_possible_cpumask();
        let count = bpf_cpumask_weight(possible);
        scx_bpf_put_cpumask(possible);
        check!(count == cpus);
        let online = scx_bpf_get_online_cpumask();
        let count = bpf_cpumask_weight(online);
        scx_bpf_put_cpumask(online);
        check!(count == cpus);

        let earlier = scx_bpf_now();
        check!(earlier > 0 && scx_bpf_now() >= earlier);
        scx_bpf_events(&raw mut events, size_of_val(&events));
        check!(events[0] >= 0 && events[20] >= 0);

        let full = scx_bpf_cpuperf_cap(0);
        check!(full > 0 && full <= 1024);
        check!(scx_bpf_cpuperf_cur(0) <= 1024);
        scx_bpf_cpuperf_set(0, 512);
        let share = some!(per_cpu!(runqueues, 0)).load(field!(rq.scx.cpuperf_target: u32));
        check!(share == 512);
        scx_bpf_cpuperf_set(0, 1024);
    }
    Ok(())
}

#[struct_ops]
fn select(_ctx: Context<StructOps>, task: Task, previous: i32, wake: u64) -> i32 {
    match choose(task, previous, wake) {
        Ok(cpu) => {
            done(2, Ok(()));
            cpu
        }
        Err(failure) => {
            each(2, Err(failure));
            previous
        }
    }
}

#[inline(always)]
fn choose(task: Task, previous: i32, wake: u64) -> Result<i32, u64> {
    let allowed = task.load(field!(task_struct.cpus_ptr: Task));
    let mut idle = false;
    let mut choice = Choice {
        previous: i64::from(previous),
        wake,
        flags: 0,
    };

    // SAFETY: The task is the one to place, and each mask is given back.
    unsafe {
        let cpu = scx_bpf_select_cpu_dfl(task, previous, wake, &raw mut idle);
        check!(cpu >= 0);
        if idle {
            return Ok(cpu);
        }
        let first = __scx_bpf_select_cpu_and(task, allowed, &raw mut choice);
        let second = scx_bpf_select_cpu_and(task, previous, wake, allowed, 0);
        check!(first >= 0 || first == -16);
        check!(second >= 0 || second == -16);
        let any = scx_bpf_pick_any_cpu(allowed, 0);
        check!(any >= 0);

        let mask = scx_bpf_get_idle_cpumask();
        let marked = bpf_cpumask_test_cpu(any.cast_unsigned(), mask);
        scx_bpf_put_idle_cpumask(mask);
        let cores = scx_bpf_get_idle_smtmask();
        let whole = bpf_cpumask_weight(cores);
        scx_bpf_put_idle_cpumask(cores);
        check!(whole <= scx_bpf_nr_cpu_ids());

        // Another processor may change the mark meanwhile.
        let cleared = scx_bpf_test_and_clear_cpu_idle(any);
        note(3, u64::from(marked) << 1 | u64::from(cleared));
        Ok(any)
    }
}

/// Whether this processor is just giving its tasks back in `release`.
#[map]
static LOSING: PerCpuArray<u64> = PerCpuArray::new(1);

#[struct_ops]
fn enqueue(_ctx: Context<StructOps>, task: Task, flags: u64) {
    each(4, inspect(task));
    if flags & kernel_enum!(scx_enq_flags::SCX_ENQ_REENQ).cast_unsigned() != 0 {
        let losing = LOSING.get(0).unwrap_or(0) != 0;
        note(if losing { 35 } else { 17 }, 1);
    }
    let slice = 2 * MILLISECOND;

    // SAFETY: This is the task to queue, and only one branch runs.
    unsafe {
        let now = scx_bpf_now();
        match now / 1024 % 5 {
            0 => {
                let mut insertion = Insertion {
                    queue: TIMES,
                    slice,
                    time: now,
                    flags,
                };
                let inserted = __scx_bpf_dsq_insert_vtime(task, &raw mut insertion);
                note(5, inserted.into());
            }
            1 => {
                scx_bpf_dsq_insert_vtime(task, TIMES, slice, now, flags);
                note(6, 1);
            }
            2 => {
                // The task waits behind the one that its processor runs.
                let local = kernel_enum!(scx_dsq_id_flags::SCX_DSQ_LOCAL).cast_unsigned();
                scx_bpf_dsq_insert___v2(task, local, slice, flags);
            }
            _ => {
                let inserted = scx_bpf_dsq_insert___v2(task, TURNS, slice, flags);
                note(7, inserted.into());
            }
        }
        let allowed = task.load(field!(task_struct.cpus_ptr: Task));
        let cpu = scx_bpf_pick_idle_cpu(allowed, 0);
        if cpu >= 0 {
            scx_bpf_kick_cpu(
                cpu,
                kernel_enum!(scx_kick_flags::SCX_KICK_IDLE).cast_unsigned(),
            );
            note(8, 1);
        }
    }
}

#[inline(always)]
fn inspect(task: Task) -> Checked {
    let id = task.load(field!(task_struct.scx.tid: u64));

    // SAFETY: This is a live task, and its group is released once.
    unsafe {
        check!(scx_bpf_task_cpu(task) >= 0);
        note(9, scx_bpf_task_running(task).into());
        let group = scx_bpf_task_cgroup(task);
        bpf_cgroup_release(group);
        check!(scx_bpf_task_set_slice(task, MILLISECOND));
        check!(scx_bpf_task_set_dsq_vtime(task, 5));
        check!(task.load(field!(task_struct.scx.dsq_vtime: u64)) == 5);
        check!(scx_bpf_tid_to_task(id).address() == task.address());
    }
    Ok(())
}

#[struct_ops]
fn dispatch(_ctx: Context<StructOps>, cpu: i32, _previous: Task) {
    each(10, rearrange(cpu));

    // SAFETY: Linux asks for work for this processor.
    let found = unsafe {
        scx_bpf_dsq_move_to_local(MOVED)
            || scx_bpf_dsq_move_to_local___v2(TURNS, 0)
            || scx_bpf_dsq_move_to_local(TIMES)
    };
    note(if found { 11 } else { 12 }, 1);
}

#[inline(always)]
fn rearrange(cpu: i32) -> Checked {
    // SAFETY: These functions serve this callback, which holds the lock.
    unsafe {
        check!(!scx_bpf_locked_rq().is_null());
        let current = scx_bpf_cpu_curr(cpu);
        check!(!current.is_null());
        check!(scx_bpf_cpu_node(cpu) == 0);

        // Insert the first task and take that back.
        let slots = scx_bpf_dispatch_nr_slots();
        check!(slots > 0);
        let first = scx_bpf_dsq_peek(TURNS);
        if first.address() != 0 {
            check!(scx_bpf_dsq_insert___v2(first, TURNS, 1, 0));
            check!(scx_bpf_dispatch_nr_slots() == slots - 1);
            scx_bpf_dispatch_cancel();
            check!(scx_bpf_dispatch_nr_slots() == slots);
            note(13, 1);
        }
    }
    shift();
    Ok(())
}

/// Move the first task of `TURNS` to one of the other queues. That fails when
/// another processor has just taken the task.
#[inline(always)]
fn shift() {
    let mut walk: Walk = [0; 6];
    let walk = &raw mut walk;

    // SAFETY: The walk ends once, and the task comes from it.
    unsafe {
        if bpf_iter_scx_dsq_new(walk, TURNS, 0) == 0 {
            let task = bpf_iter_scx_dsq_next(walk);
            if !task.is_null() {
                let now = scx_bpf_now();
                scx_bpf_dsq_move_set_slice(walk, 3 * MILLISECOND);
                if (now / 1024).is_multiple_of(2) {
                    if scx_bpf_dsq_move(walk, task, MOVED, 0) {
                        note(14, 1);
                    }
                } else {
                    scx_bpf_dsq_move_set_vtime(walk, now);
                    if scx_bpf_dsq_move_vtime(walk, task, TIMES, 0) {
                        note(15, 1);
                    }
                }
            }
        }
        bpf_iter_scx_dsq_destroy(walk);
    }
}

/// A task of a higher class takes the processor.
#[struct_ops]
fn release(_ctx: Context<StructOps>, _cpu: i32, _info: KernelPtr<u8>) {
    let Some(losing) = LOSING.slot(0) else {
        return;
    };
    losing.set(1);

    // SAFETY: Only this callback may call it.
    let count = unsafe { scx_bpf_reenqueue_local() };
    losing.set(0);
    note(16, 1);
    if count > 0 {
        note(37, count.into());
    }
}

/// Let the scheduler place the tasks of `TURNS` again. The host associates
/// this with the scheduler that runs.
#[syscall]
fn again() {
    // SAFETY: The queue exists.
    unsafe { scx_bpf_dsq_reenq(TURNS, 0) };
}

/// The same for the tasks that wait for this processor.
#[syscall]
fn again_here() {
    // SAFETY: The function has no arguments.
    unsafe { scx_bpf_reenqueue_local___v2() };
}

/// End the scheduler with an error, for which Linux asks for a report.
#[syscall]
fn fail() {
    let format = *b"rsl %d\0\0";
    let value = 77u64;

    // SAFETY: The text is terminated and names one value.
    unsafe { scx_bpf_error_bstr(format.as_ptr(), &raw const value, 8) };
    note(18, 1);
}

#[struct_ops]
fn report(_ctx: Context<StructOps>, _info: KernelPtr<u8>) {
    let format = *b"rsl says %d\n\0\0\0\0";
    let value = 78u64;

    // SAFETY: The text is terminated and names one value.
    unsafe { scx_bpf_dump_bstr(format.as_ptr(), &raw const value, 8) };
    note(19, 1);
}

static MESSAGE: [u8; 7] = *b"rsl 77\0";
static REPORT: [u8; 12] = *b"rsl says 78\0";

/// Find both texts in what Linux tells about the end.
#[struct_ops]
fn end(_ctx: Context<StructOps>, info: KernelPtr<u8>) {
    let message = info.load(field!(scx_exit_info.msg: Task));
    let dump = info.load(field!(scx_exit_info.dump: Task));

    // SAFETY: The function reads the kernel's texts without faults.
    unsafe {
        let message = bpf_strstr(message, MESSAGE.as_ptr().cast());
        let dump = bpf_strstr(dump, REPORT.as_ptr().cast());
        note(20, u64::from(message >= 0) << 1 | u64::from(dump >= 0));
    }
    note(21, info.load(field!(scx_exit_info.kind: u32)).into());
}

/// Keeps idle processors by memory node.
#[struct_ops]
static NODES: sched_ext_ops = sched_ext_ops {
    select_cpu: nearest,
    exit: end,
    flags: 64, // SCX_OPS_BUILTIN_IDLE_PER_NODE
    timeout_ms: 5000,
    name: "rsl_nodes",
};

#[struct_ops]
fn nearest(_ctx: Context<StructOps>, task: Task, previous: i32, _wake: u64) -> i32 {
    match near(task) {
        Ok(cpu) => {
            done(22, Ok(()));
            cpu
        }
        Err(failure) => {
            each(22, Err(failure));
            previous
        }
    }
}

#[inline(always)]
fn near(task: Task) -> Result<i32, u64> {
    let allowed = task.load(field!(task_struct.cpus_ptr: Task));

    // SAFETY: Each mask is given back once.
    unsafe {
        let mask = scx_bpf_get_idle_cpumask_node(0);
        let count = bpf_cpumask_weight(mask);
        scx_bpf_put_idle_cpumask(mask);
        let cores = scx_bpf_get_idle_smtmask_node(0);
        let whole = bpf_cpumask_weight(cores);
        scx_bpf_put_idle_cpumask(cores);
        check!(count <= scx_bpf_nr_cpu_ids() && whole <= scx_bpf_nr_cpu_ids());
        let idle = scx_bpf_pick_idle_cpu_node(allowed, 0, 0);
        check!(idle >= 0 || idle == -16);
        let any = scx_bpf_pick_any_cpu_node(allowed, 0, 0);
        check!(any >= 0);
        Ok(if idle >= 0 { idle } else { any })
    }
}

/// `struct scx_cid_topo`: the first number of the core, cache, memory node and
/// shard of a CPU, each followed by an index.
type Place = [i32; 8];

/// The kernel's `scx_cmask` for up to 64 CPUs. It wants one word more than
/// these need, for sets that start in the middle of a word.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Cpus {
    first: u32,
    count: u32,
    words: u32,
    unused: u32,
    bits: u64,
    spare: u64,
}

/// What the two schedulers below keep in their arena.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Shared {
    /// The number that each of the two CPUs gets.
    cids: [i32; 2],

    /// The first number of each shard.
    shards: [i32; 2],

    /// Every CPU.
    all: Cpus,

    /// The CPUs that Linux did not hand over.
    denied: Cpus,

    /// The CPUs that the inner scheduler has, as the outer one sees them.
    held: Cpus,

    /// The same as the inner one sees them.
    own: Cpus,

    /// The cgroup of the inner scheduler.
    group: u64,
}

#[map]
static SHARED: Arena<Shared> = Arena::new(64);

/// Every right on a CPU, and the one to choose its speed.
const RIGHTS: u64 = 15;
const SPEED: u64 = 8;

/// Counts CPUs from the last to the first, and lets another scheduler have a
/// cgroup.
#[struct_ops]
static OUTER: sched_ext_ops_cid = sched_ext_ops_cid {
    init_cids: reverse,
    init: count,
    enqueue: accept,
    dispatch: share,
    sub_attach: admit,
    sub_detach: dismiss,
    exit: closed,
    timeout_ms: 5000,
    name: "rsl_outer",
};

#[inline(always)]
fn place<M>(field: usize) -> ArenaPtr<M> {
    SHARED.root_ptr().byte_add(field as u64).cast()
}

#[struct_ops(sleepable)]
fn reverse() -> i32 {
    let shared = SHARED.root().parts();

    // SAFETY: Both lists are as long as the call says.
    unsafe {
        let cpus = scx_bpf_nr_cpu_ids();
        if let Some(first) = shared.cids.at(0) {
            first.set(1);
        }
        scx_bpf_cid_override(
            place(offset_of!(Shared, cids)),
            cpus,
            place(offset_of!(Shared, shards)),
            1,
        );
    }
    note(23, 1);
    0
}

#[struct_ops(sleepable)]
fn count() -> i32 {
    done(24, numbers());
    0
}

#[inline(always)]
fn numbers() -> Checked {
    let mut topology: Place = [-9; 8];

    // SAFETY: The buffer has its size.
    unsafe {
        check!(scx_bpf_nr_cids() == 2 && scx_bpf_nr_online_cids() == 2);
        check!(scx_bpf_cid_to_cpu(0) == 1 && scx_bpf_cid_to_cpu(1) == 0);
        check!(scx_bpf_cpu_to_cid(0) == 1 && scx_bpf_cpu_to_cid(1) == 0);
        scx_bpf_cid_topo(1, &raw mut topology, size_of::<Place>());
        check!(topology[0] == -1 && topology[6] == 0 && topology[7] == 0);
        let online = some!(SHARED.slot(scx_bpf_online_cmask())).parts();
        check!(online.count.get() == 2 && online.bits.get() == 0b11);
        let this = scx_bpf_this_cid();
        check!(this == 0 || this == 1);
        let full = scx_bpf_cidperf_cap(0);
        check!(full > 0 && full <= 1024);
        check!(scx_bpf_cidperf_cur(0) <= 1024);
        check!(scx_bpf_cidperf_set(0, 512) == 0);
        let share = some!(per_cpu!(runqueues, 1)).load(field!(rq.scx.cpuperf_target: u32));
        check!(share == 512);
        check!(scx_bpf_cidperf_set(0, 1024) == 0);
    }
    Ok(())
}

#[struct_ops]
fn accept(_ctx: Context<StructOps>, task: Task, flags: u64) {
    global(task, flags);

    // SAFETY: Any task of the scheduler has a CPU.
    unsafe { scx_bpf_kick_cid(scx_bpf_task_cid(task), 0) };
}

/// Queue a task where every CPU looks.
#[inline(always)]
fn global(task: Task, flags: u64) {
    let queue = kernel_enum!(scx_dsq_id_flags::SCX_DSQ_GLOBAL).cast_unsigned();

    // SAFETY: This is the task that the scheduler was asked to queue.
    unsafe { scx_bpf_dsq_insert___v2(task, queue, 2 * MILLISECOND, flags) };
}

#[struct_ops]
fn share(_ctx: Context<StructOps>, cid: i32, _previous: Task) {
    each(26, here(cid));
    let group = SHARED.root().parts().group.get();

    // SAFETY: Linux ignores a cgroup without a scheduler.
    if group != 0 && unsafe { scx_bpf_sub_dispatch(group) } {
        note(27, 1);
    }
}

#[inline(always)]
fn here(cid: i32) -> Checked {
    // SAFETY: The callback gets the number of its own CPU.
    unsafe {
        check!(scx_bpf_this_cid() == cid);
        check!(!scx_bpf_cid_curr(cid).is_null());
    }
    Ok(())
}

/// Let a scheduler in and give it every right on every CPU.
#[struct_ops(sleepable)]
fn admit(_ctx: Context<StructOps>, arguments: KernelPtr<u8>) -> i32 {
    let inner = arguments.load(field!(scx_sub_attach_args.ops: Task));
    let group = inner.load(field!(sched_ext_ops.sub_cgroup_id: u64));
    done(25, hand_over(group));
    0
}

#[inline(always)]
fn hand_over(group: u64) -> Checked {
    let shared = SHARED.root().parts();
    for set in [shared.all, shared.denied, shared.held, shared.own] {
        let set = set.parts();
        set.count.set(2);
        set.words.set(2);
    }
    shared.all.parts().bits.set(0b11);
    shared.group.set(group);

    // SAFETY: Every set is in the arena and says how long it is.
    unsafe {
        let all = place(offset_of!(Shared, all));
        check!(scx_bpf_sub_grant(group, RIGHTS, all, place(offset_of!(Shared, denied))) == 0);
        check!(shared.denied.parts().bits.get() == 0);
        check!(scx_bpf_sub_caps(group, RIGHTS, place(offset_of!(Shared, held))) == 0);
        check!(shared.held.parts().bits.get() == 0b11);
    }
    Ok(())
}

#[struct_ops(sleepable)]
fn dismiss(_ctx: Context<StructOps>, _arguments: KernelPtr<u8>) {
    note(33, 1);
}

/// The host associates this with the outer scheduler: take back one right,
/// then end the inner one.
#[syscall]
fn take_back() {
    done(31, expel());
}

#[inline(always)]
fn expel() -> Checked {
    let shared = SHARED.root().parts();
    let group = shared.group.get();
    let format = *b"rsl %d\0\0";
    let value = 77u64;

    // SAFETY: As in `hand_over`, and the text names one value.
    unsafe {
        scx_bpf_sub_revoke(group, SPEED, place(offset_of!(Shared, all)));
        check!(scx_bpf_sub_caps(group, SPEED, place(offset_of!(Shared, held))) == 0);
        check!(shared.held.parts().bits.get() == 0);
        check!(scx_bpf_sub_kill_bstr(group, format.as_ptr(), &raw const value, 8) == 0);
    }
    Ok(())
}

#[struct_ops]
fn closed(_ctx: Context<StructOps>, info: KernelPtr<u8>) {
    note(21, info.load(field!(scx_exit_info.kind: u32)).into());
}

/// Runs the tasks of one cgroup, which the host names.
#[struct_ops]
static INNER: sched_ext_ops_cid = sched_ext_ops_cid {
    enqueue: take,
    sub_caps_updated: rights,
    sub_ecaps_updated: effective,
    exit: killed,
    timeout_ms: 5000,
    name: "rsl_inner",
};

#[struct_ops]
fn take(_ctx: Context<StructOps>, task: Task, flags: u64) {
    global(task, flags);
    note(28, 1);
}

#[struct_ops]
fn effective(_ctx: Context<StructOps>, _cid: i32, _before: u64, after: u64) {
    note(29, after);
}

/// Ask for the rights that this scheduler has itself.
#[struct_ops]
fn rights(_ctx: Context<StructOps>, _cids: ArenaPtr<Cpus>, _changed: u64) {
    each(30, own());
}

#[inline(always)]
fn own() -> Checked {
    // SAFETY: As in `hand_over`.
    unsafe { check!(scx_bpf_sub_caps(0, 1, place(offset_of!(Shared, own))) == 0) };
    check!(SHARED.root().parts().own.parts().bits.get() == 0b11);
    Ok(())
}

#[struct_ops]
fn killed(_ctx: Context<StructOps>, info: KernelPtr<u8>) {
    let message = info.load(field!(scx_exit_info.msg: Task));

    // SAFETY: The function reads the kernel's text without faults.
    let found = unsafe { bpf_strstr(message, MESSAGE.as_ptr().cast()) } >= 0;
    let kind = info.load(field!(scx_exit_info.kind: u32));
    note(32, u64::from(kind) << 1 | u64::from(found));
}
