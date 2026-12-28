//! Call functions of the kernel and of its modules, and read its structures
//! by the names of their members.

#![no_std]
#![no_main]

use core::ops::ControlFlow;

use rsl_ebpf::Text;
use rsl_ebpf::producer::context::{BtfTracePoint, Classifier, Context, FEntry, Verdict};
use rsl_ebpf::producer::{
    KernelPtr, Task, cpu, each, fentry, field, kernel_enum, kernel_has, kernel_size, per_cpu, rcu,
    syscall, task, tc, tp_btf,
};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};
use notes::note;

rsl_ebpf::object!(license: "GPL");

unsafe extern "C" {
    /// Not in any kernel.
    fn bpf_rsl_never_there(task: *const u8) -> i32;

    fn bpf_skb_ct_lookup(
        packet: *const u8,
        tuple: *const [u32; 3],
        tuple_len: u32,
        options: *mut Lookup,
        options_len: u32,
    ) -> *mut u8;
    fn bpf_ct_release(connection: *mut u8);
}

/// `bpf_ct_opts` as Linux 6.0 introduced it.
#[repr(C)]
struct Lookup {
    network: i32,
    error: i32,
    protocol: u8,
    direction: u8,
    reserved: [u8; 2],
}

/// Take a task by its ID and look at its members.
#[fentry(bpf_fentry_test1)]
fn members(_ctx: Context<FEntry>) {
    done(0, init());
}

#[inline(always)]
fn init() -> Checked {
    let held = some!(Task::from_pid(1));
    let init = held.pointer();
    check!(init.load(field!(task_struct.pid: i32)) == 1);
    check!(init.get(field!(task_struct.tgid: i32)) == Ok(1));
    check!(good!(init.get(field!(task_struct.comm: Text<16>))).is(c"init"));

    // A member behind a pointer, inside of an array.
    let id = init.load(field!(task_struct.thread_pid: KernelPtr<u8>));
    check!(good!(id.get(field!(pid.numbers[0].nr: i32))) == 1);

    // The task that runs this is the same one.
    check!(task::<u8>().address() == init.address());
    check!(Task::from_pid(i32::MAX).is_none());
    check!(field!(task_struct.pid: i32).offset() < kernel_size!(task_struct));
    check!(kernel_size!(task_struct.comm) == 16);
    Ok(())
}

/// Use what this kernel lacks only behind a check.
#[fentry(bpf_fentry_test1)]
fn checks(_ctx: Context<FEntry>) {
    done(1, absent());
}

#[inline(always)]
fn absent() -> Checked {
    check!(kernel_has!(fn bpf_task_from_pid));
    check!(kernel_has!(task_struct));
    check!(kernel_has!(task_struct.mm));
    check!(kernel_has!(enum bpf_func_id::BPF_FUNC_loop));
    check!(!kernel_has!(rsl_never_there));
    check!(!kernel_has!(enum bpf_func_id::BPF_FUNC_rsl));
    check!(kernel_enum!(bpf_func_id::BPF_FUNC_loop) == 181);
    check!(kernel_enum!(bpf_map_type::BPF_MAP_TYPE_RINGBUF) == 27);
    if kernel_has!(fn bpf_rsl_never_there) {
        // SAFETY: The verifier refuses this wherever it can be reached.
        note(
            63,
            u64::from(unsafe { bpf_rsl_never_there(core::ptr::null()) }.unsigned_abs()),
        );
    }
    if kernel_has!(task_struct.rsl_never_there) {
        note(
            63,
            task::<u8>().load(field!(task_struct.rsl_never_there: u64)),
        );
    }
    Ok(())
}

/// Read the scheduler's queue of this CPU and of others.
#[fentry(bpf_fentry_test1)]
fn queues(_ctx: Context<FEntry>) {
    done(2, processors());
}

#[inline(always)]
fn processors() -> Checked {
    let queue = per_cpu!(runqueues);
    check!(queue.load(field!(rq.cpu: i32)).unsigned_abs() == cpu());
    let second = some!(per_cpu!(runqueues, 1));
    check!(second.load(field!(rq.cpu: i32)) == 1);
    check!(per_cpu!(runqueues, 100_000).is_none());
    Ok(())
}

/// Count with the kernel's own iterator, in a program that may sleep.
#[syscall]
fn numbers() {
    done(3, count());
}

#[inline(always)]
fn count() -> Checked {
    let mut sum = 0u64;
    good!(each(-1..1000, |number| {
        sum += u64::from(number.unsigned_abs());
        if number == 99 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }));
    check!(sum == 1 + 99 * 100 / 2);
    good!(each(5..5, |_| {
        sum = 0;
        ControlFlow::Continue(())
    }));
    check!(each(0..1 << 24, |_| ControlFlow::Break(())) == Err(-7));
    check!(sum != 0);
    let pid = rcu(|| {
        let parent = task::<u8>().load(field!(task_struct.real_parent: KernelPtr<u8>));
        parent.load(field!(task_struct.pid: i32))
    });
    check!(pid == 0);
    Ok(())
}

/// Hold a new thread of the test, which comes as a parameter.
#[tp_btf(sched_process_fork)]
fn forked(_ctx: Context<BtfTracePoint>, _parent: KernelPtr<u8>, child: KernelPtr<u8>) {
    let Some(held) = Task::hold(child) else {
        return;
    };
    let child = held.pointer();
    if child.load(field!(task_struct.tgid: i32)) == 1 {
        let pid = child.load(field!(task_struct.pid: i32));
        note(4, u64::from(pid.unsigned_abs()));
    }
}

/// Call functions of a module, which this object is bound to or not.
#[tc]
fn connections(ctx: Context<Classifier>) -> Verdict<Classifier> {
    if !kernel_has!(fn bpf_skb_ct_lookup) || !kernel_has!(fn bpf_ct_release) {
        note(5, 1);
        return ctx.pass();
    }
    let tuple = [u32::from_ne_bytes([127, 0, 0, 1]); 3];
    let mut options = Lookup {
        network: -1,
        error: 0,
        protocol: 17,
        direction: 0,
        reserved: [0; 2],
    };

    // SAFETY: The tuple and the options have the layouts and sizes that this
    // function takes. The packet is this program's own.
    let found =
        unsafe { bpf_skb_ct_lookup(ctx.as_ptr(), &raw const tuple, 12, &raw mut options, 12) };
    if !found.is_null() {
        // SAFETY: The lookup returned a connection that this program holds.
        unsafe { bpf_ct_release(found) };
    }

    // There is no such connection, which is ENOENT.
    note(6, u64::from(options.error.unsigned_abs()));
    ctx.pass()
}

/// Find the variable of another module.
#[tc]
fn template(ctx: Context<Classifier>) -> Verdict<Classifier> {
    if kernel_has!(static nft_ct_pcpu_template) {
        let copy = per_cpu!(nft_ct_pcpu_template, 0).map_or(0, KernelPtr::address);
        note(7, u64::from(copy != 0));
    }
    ctx.pass()
}
