//! Run code later with timers, queued work and task work, and guard values
//! with locks.

#![no_std]
#![no_main]

use core::ffi::c_void;

use rsl_ebpf::fields::{Boottime, Realtime};
use rsl_ebpf::producer::context::{BtfTracePoint, Classifier, Context, FEntry, Verdict};
use rsl_ebpf::producer::maps::Slot;
use rsl_ebpf::producer::{
    Array, ArrayOfMaps, CgroupStorage, HashMap, KernelPtr, LruHashMap, ResizableHashMap,
    TaskStorage, Update, UserPtr, boot_ns, cpu, fentry, irqs_off, map, no_preempt, pid_tgid,
    raw_tp, syscall, task, tc, tp_btf,
};
use rsl_ebpf::{Plain, ResilientLock, SpinLock, TaskWork, Timer, Work};

#[path = "../notes.rs"]
mod notes;

#[macro_use]
#[path = "../checks.rs"]
mod checks;

use checks::{Checked, done};
use notes::note;

rsl_ebpf::object!(license: "GPL");

const MILLISECOND: u64 = 1_000_000;

/// Everything that Linux allows together in one value.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Session {
    packets: u64,

    idle: Timer,

    extra: Work,

    soon: TaskWork,

    bytes: u32,

    lock: SpinLock,
}

const EMPTY: Session = Session {
    packets: 0,
    idle: Timer::new(),
    extra: Work::new(),
    soon: TaskWork::new(),
    bytes: 0,
    lock: SpinLock::new(),
};

#[map]
static SESSIONS: HashMap<u32, Session> = HashMap::new(16);

/// The same layout without anything that belongs to Linux.
#[map]
static PLAIN: HashMap<u32, [u64; 7]> = HashMap::new(16);

/// Keep a session until its timer runs.
#[syscall]
fn expire() {
    done(0, expiring());
}

#[inline(always)]
fn expiring() -> Checked {
    good!(SESSIONS.update(&1, &EMPTY, Update::Any));
    let session = some!(SESSIONS.slot(&1)).parts();
    session.packets.set(5);
    check!(session.idle.start(MILLISECOND) == Err(-22));
    good!(session.idle.prepare(&SESSIONS, |sessions, id, session| {
        let packets = session.parts().packets.get();
        let removed = sessions.delete(&id).is_ok();
        note(1, packets << 8 | u64::from(id) << 1 | u64::from(removed));
    }));

    // Setting up a timer twice only changes its function.
    good!(session.idle.prepare(&SESSIONS, |sessions, id, session| {
        let packets = session.parts().packets.get();
        let removed = sessions.delete(&id).is_ok();
        note(2, packets << 8 | u64::from(id) << 1 | u64::from(removed));
    }));
    good!(session.idle.start(MILLISECOND));
    Ok(())
}

unsafe extern "C" {
    fn bpf_timer_cancel_async(timer: *mut c_void) -> i32;
}

/// Stop one timer, and leave another for the host to replace.
#[syscall]
fn cancel() {
    done(3, cancelling());
}

#[inline(always)]
fn cancelling() -> Checked {
    good!(SESSIONS.update(&2, &EMPTY, Update::Any));
    let session = some!(SESSIONS.slot(&2)).parts();
    good!(unwanted(session.idle));
    check!(!good!(session.idle.cancel()));

    // Stopping it takes the function away.
    check!(session.idle.start(MILLISECOND) == Err(-22));
    good!(unwanted(session.idle));
    good!(session.idle.start(50 * MILLISECOND));
    check!(good!(session.idle.cancel()));

    // Without waiting for a function that already runs.
    let idle = session.idle.as_ptr().cast();
    good!(unwanted(session.idle));
    good!(session.idle.start(50 * MILLISECOND));

    // SAFETY: This is a timer that was set up in a map.
    unsafe {
        check!(bpf_timer_cancel_async(idle) == 1);
        check!(bpf_timer_cancel_async(idle) == 0);
    }

    good!(SESSIONS.update(&3, &EMPTY, Update::Any));
    let session = some!(SESSIONS.slot(&3)).parts();
    good!(unwanted(session.idle));
    good!(session.idle.start(50 * MILLISECOND));
    Ok(())
}

/// Set up a timer that must never run.
#[inline(always)]
fn unwanted(timer: Slot<Timer>) -> Result<(), i64> {
    timer.prepare(&SESSIONS, |_, id, _| note(4, id.into()))
}

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Tick {
    timer: Timer<Realtime>,

    count: u64,
}

#[map]
static TICKS: Array<Tick> = Array::new(2);

/// Start a timer that starts itself again until it ran three times.
#[syscall]
fn repeat() {
    done(5, repeating());
}

#[inline(always)]
fn repeating() -> Checked {
    let tick = some!(TICKS.slot(1)).parts();
    good!(tick.timer.prepare(&TICKS, |_, index, tick| {
        let tick = tick.parts();
        tick.count.add(1);
        note(6, u64::from(index) << 8 | tick.count.get());
        if tick.count.get() < 3 {
            let _ = tick.timer.start(MILLISECOND);
        }
    }));
    good!(tick.timer.start(MILLISECOND));
    Ok(())
}

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Alarm {
    timer: Timer<Boottime>,

    due: u64,
}

#[map]
static ALARMS: LruHashMap<u64, Alarm> = LruHashMap::new(64);

/// Wait for a point in time.
#[syscall]
fn alarm() {
    done(7, setting());
}

#[inline(always)]
fn setting() -> Checked {
    let new = Alarm {
        timer: Timer::new(),
        due: boot_ns() + 2 * MILLISECOND,
    };
    good!(ALARMS.update(&9, &new, Update::Any));
    let alarm = some!(ALARMS.slot(&9)).parts();
    good!(alarm.timer.prepare(&ALARMS, |_, key, alarm| {
        let late = boot_ns() >= alarm.parts().due.get();
        note(8, key << 1 | u64::from(late));
    }));
    good!(alarm.timer.start_at(new.due));
    Ok(())
}

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Local {
    timer: Timer,

    cpu: u64,
}

#[map]
static LOCALS: ResizableHashMap<[u8; 6], Local> = ResizableHashMap::new(16);

/// Run a timer on the CPU that started it.
#[syscall]
fn local() {
    done(9, staying());
}

#[inline(always)]
fn staying() -> Checked {
    let key = [1, 2, 3, 4, 5, 6];
    let new = Local {
        timer: Timer::new(),
        cpu: 0,
    };
    good!(LOCALS.update(&key, &new, Update::Any));
    let local = some!(LOCALS.slot(&key)).parts();
    good!(local.timer.prepare(&LOCALS, |_, key, local| {
        let same = local.parts().cpu.get() == u64::from(cpu());
        note(10, u64::from(key[5]) << 1 | u64::from(same));
    }));

    // Between the two lines the program must not move to another CPU.
    no_preempt(|| {
        local.cpu.set(cpu().into());
        local.timer.start_here(MILLISECOND)
    })
    .map_err(|_| u64::from(line!()))
}

/// Queue a function that may wait. The verifier accepts the read that waits
/// only in such a function.
#[tc]
fn queue(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(11, queueing());
    ctx.pass()
}

#[inline(always)]
fn queueing() -> Checked {
    good!(SESSIONS.update(&4, &EMPTY, Update::Any));
    let extra = some!(SESSIONS.slot(&4)).parts().extra;
    good!(extra.prepare(&SESSIONS, |sessions, id, _| {
        let read = UserPtr::<u64>::from_address(8).read_waiting();
        let removed = sessions.delete(&id).is_ok();
        note(
            12,
            u64::from(id) << 2 | u64::from(read.is_err()) << 1 | u64::from(removed),
        );
    }));
    good!(extra.start());
    Ok(())
}

/// Run a function in the current task before it returns to its own code.
#[fentry(bpf_fentry_test1)]
fn soon(_ctx: Context<FEntry>) {
    done(13, scheduling());
}

#[inline(always)]
fn scheduling() -> Checked {
    let me: KernelPtr<u8> = task();
    good!(SESSIONS.update(&5, &EMPTY, Update::Any));
    let signal = some!(SESSIONS.slot(&5)).parts();
    signal.packets.set(pid_tgid());
    good!(signal.soon.on_signal(me, &SESSIONS, |_, _, session| {
        note(14, u64::from(session.parts().packets.get() == pid_tgid()));
    }));

    good!(SESSIONS.update(&6, &EMPTY, Update::Any));
    let resume = some!(SESSIONS.slot(&6)).parts();
    resume.packets.set(pid_tgid());
    good!(resume.soon.on_resume(me, &SESSIONS, |_, _, session| {
        note(15, u64::from(session.parts().packets.get() == pid_tgid()));
    }));
    Ok(())
}

#[map]
static SEATS: Array<Session> = Array::new(1);

#[map]
static GUESTS: ResizableHashMap<u32, Session> = ResizableHashMap::new(4);

/// Start a timer in each kind of map that can replace a value under its lock.
#[syscall]
fn arm() {
    done(23, arming());
}

#[inline(always)]
fn arming() -> Checked {
    good!(SESSIONS.update(&10, &EMPTY, Update::Any));
    let session = some!(SESSIONS.slot(&10)).parts();
    good!(session.idle.prepare(&SESSIONS, |_, _, session| {
        note(24, session.parts().packets.get());
    }));
    good!(session.idle.start(50 * MILLISECOND));

    good!(GUESTS.update(&10, &EMPTY, Update::Any));
    let guest = some!(GUESTS.slot(&10)).parts();
    good!(guest.idle.prepare(&GUESTS, |_, _, _| note(25, 1)));
    good!(guest.idle.start(50 * MILLISECOND));

    let seat = some!(SEATS.slot(0)).parts();
    good!(seat.idle.prepare(&SEATS, |_, _, _| note(25, 2)));
    good!(seat.idle.start(50 * MILLISECOND));
    Ok(())
}

/// Two numbers that must change together.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Totals {
    lock: SpinLock,

    packets: u32,

    bytes: u64,
}

const TOTALS: Totals = Totals {
    lock: SpinLock::new(),
    packets: 1,
    bytes: 100,
};

#[map]
static TOTAL: Array<Totals> = Array::new(1);

#[map]
static BY_PORT: HashMap<u16, Totals> = HashMap::new(4);

#[map]
static BY_PEER: ResizableHashMap<u32, Totals> = ResizableHashMap::new(4);

/// Change and replace values under their locks.
#[tc]
fn locked(ctx: Context<Classifier>) -> Verdict<Classifier> {
    done(16, locking());
    ctx.pass()
}

#[inline(always)]
fn locking() -> Checked {
    good!(TOTAL.set_locked(0, &TOTALS));
    good!(BY_PORT.update(&80, &TOTALS, Update::Any));
    good!(BY_PORT.update_locked(&80, &TOTALS));
    good!(BY_PEER.update(&7, &TOTALS, Update::Any));
    good!(BY_PEER.update_locked(&7, &TOTALS));
    let total = some!(TOTAL.slot(0)).parts();
    let bytes = total.lock.with(|| {
        total.packets.set(total.packets.get() + 1);
        total.bytes.set(total.bytes.get() + 60);
        total.bytes.get()
    });
    check!(bytes == 160);
    let port = some!(BY_PORT.slot(&80)).parts();
    check!(port.lock.with(|| port.packets.get()) == 1);
    Ok(())
}

/// Add to the totals from many programs at once.
#[tc]
fn contend(ctx: Context<Classifier>) -> Verdict<Classifier> {
    if let Some(total) = TOTAL.slot(0) {
        let total = total.parts();
        total.lock.with(|| {
            total.packets.set(total.packets.get() + 1);
            total.bytes.set(total.bytes.get() + 60);
        });
    }
    ctx.pass()
}

#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Usage {
    calls: u64,

    lock: ResilientLock,

    parts: u32,
}

const USAGE: Usage = Usage {
    calls: 0,
    lock: ResilientLock::new(),
    parts: 0,
};

#[map]
static USED: HashMap<u32, Usage> = HashMap::new(4);

#[map]
static THREADS: TaskStorage<Usage> = TaskStorage::new();

#[map]
static GROUPS: CgroupStorage<Usage> = CgroupStorage::new();

/// Take the locks that a tracing program can use everywhere.
#[fentry(bpf_fentry_test1)]
fn resilient(_ctx: Context<FEntry>) {
    done(17, resisting());
}

#[inline(always)]
fn resisting() -> Checked {
    good!(USED.update(&1, &USAGE, Update::Any));
    good!(USED.update(&2, &USAGE, Update::Any));
    let used = some!(USED.slot(&1)).parts();
    good!(used.lock.with(|| used.calls.set(used.calls.get() + 1)));
    good!(
        used.lock
            .with_irqs_off(|| used.calls.set(used.calls.get() + 1))
    );
    check!(used.calls.get() == 2);

    let thread = some!(THREADS.current_or(&USAGE)).parts();
    good!(
        thread
            .lock
            .with(|| thread.parts.set(thread.parts.get() + 1))
    );
    check!(thread.parts.get() == 1);
    check!(irqs_off(cpu) < 64);
    Ok(())
}

/// Take a lock where Linux refuses a [`SpinLock`].
#[raw_tp(sys_enter)]
fn everywhere() {
    if let Some(used) = USED.slot(&2) {
        let used = used.parts();
        let _ = used.lock.with(|| used.calls.set(used.calls.get() + 1));
    }
}

/// Lock a value that belongs to a new cgroup.
#[tp_btf(cgroup_mkdir)]
fn grouped(_: Context<BtfTracePoint>, group: KernelPtr<u8>, _path: KernelPtr<u8>) {
    done(18, grouping(group));
}

#[inline(always)]
fn grouping(group: KernelPtr<u8>) -> Checked {
    let usage = some!(GROUPS.slot_or(group, &USAGE)).parts();
    good!(usage.lock.with(|| usage.calls.set(3)));
    check!(usage.calls.get() == 3);
    Ok(())
}

#[map]
static SHARDS: ArrayOfMaps<HashMap<u32, Local>> = ArrayOfMaps::new(2, HashMap::new(4));

/// Use a timer in a map that the host put into another one.
#[syscall]
fn nested() {
    done(19, nesting());
}

#[inline(always)]
fn nesting() -> Checked {
    let shard = some!(SHARDS.get(1));
    let new = Local {
        timer: Timer::new(),
        cpu: 40,
    };
    good!(shard.update(&3, &new, Update::Any));
    let local = some!(shard.slot(&3)).parts();
    good!(local.timer.prepare(shard, |shard, key, local| {
        let value = local.parts().cpu.get();
        let removed = shard.delete(&key).is_ok();
        note(20, value << 1 | u64::from(removed));
    }));
    good!(local.timer.start(MILLISECOND));
    Ok(())
}

/// Start a timer that the host does not wait for.
#[syscall]
fn abandon() {
    done(21, abandoning());
}

#[inline(always)]
fn abandoning() -> Checked {
    good!(SESSIONS.update(&8, &EMPTY, Update::Any));
    let session = some!(SESSIONS.slot(&8)).parts();
    good!(
        session
            .idle
            .prepare(&SESSIONS, |_, id, _| note(22, id.into()))
    );
    good!(session.idle.start(50 * MILLISECOND));
    Ok(())
}
