//! Run the programs of the object `timers`, wait for what they put off, and
//! read and replace values under their locks.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{Array, Descriptors, HashMap, MapData, Object, Update, take};
use rsl_ebpf::program::Hook;
use rsl_ebpf::{Plain, ResilientLock, SpinLock, TaskWork, Timer, Work};

use super::functions::Notes;
use super::helpers::App;
use super::packets::{cgroups, synthetic};
use super::{Result, part};

const TEST: &str = "bpf_fentry_test1";

/// Longer than every timer that the programs start.
const LATER: Duration = Duration::from_millis(150);

/// How often each of two threads takes the same lock.
const RUNS: u32 = 20_000;

/// The value of `SESSIONS`.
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

impl Session {
    fn new(packets: u64) -> Self {
        Self {
            packets,
            idle: Timer::new(),
            extra: Work::new(),
            soon: TaskWork::new(),
            bytes: 0,
            lock: SpinLock::new(),
        }
    }
}

/// The value of the maps that show what a [`SpinLock`] guards.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Totals {
    lock: SpinLock,

    packets: u32,

    bytes: u64,
}

impl Totals {
    fn new(packets: u32, bytes: u64) -> Self {
        Self {
            lock: SpinLock::new(),
            packets,
            bytes,
        }
    }

    fn numbers(self) -> (u32, u64) {
        (self.packets, self.bytes)
    }
}

/// The value of `USED`.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Usage {
    calls: u64,

    lock: ResilientLock,

    parts: u32,
}

pub(super) fn run() -> Result<()> {
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let bytes = fs::read("/timers.o")?;
    let image = Image::parse(&bytes)?;
    cgroups()?;
    let mut app = App::load("timers", &image.bind_for(&Globals::default(), &btf)?)?;
    part("timers: delays", || delays(&mut app))?;
    part("timers: queues", || queues(&mut app, &btf))?;
    part("timers: locks", || locks(&mut app, &btf))?;
    part("timers: inner", || inner(&mut app))?;
    part("timers: pins", || pins(&image, &btf))?;
    leave(app)
}

/// Load and run a program that needs no hook.
pub(super) fn call(app: &mut App, name: &str, slot: u32) -> Result<()> {
    load(app, name)?;
    app.program(name)?.run(&mut [])?;
    app.passed(name, slot, 1)
}

pub(super) fn load(app: &mut App, name: &str) -> Result<()> {
    app.object
        .program_mut(name)
        .ok_or("missing program")?
        .load()
        .map_err(|error| format!("loading {name}: {error}").into())
}

/// Wait until a function that a program put off ran `calls` times.
fn wait(notes: &Notes, slot: u32, calls: u64) -> Result<()> {
    let start = Instant::now();
    while notes.count(slot)? < calls && start.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

fn delays(app: &mut App) -> Result<()> {
    let sessions: HashMap<u32, Session> = take(&mut app.object, "SESSIONS")?;
    call(app, "expire", 0)?;
    wait(&app.notes, 2, 1)?;
    app.noted("the timer", 2, 1, 5 << 8 | 1 << 1 | 1)?;
    assert!(sessions.get(&1).is_err());

    // Replacing the entry stops its timer.
    call(app, "cancel", 3)?;
    sessions.update(&3, &Session::new(7), Update::Replace)?;
    assert_eq!(sessions.get(&3)?.packets, 7);

    for (name, slot, later, calls, value) in [
        ("repeat", 5, 6, 3, 1 << 8 | 3),
        ("alarm", 7, 8, 1, 9 << 1 | 1),
        ("local", 9, 10, 1, 6 << 1 | 1),
    ] {
        call(app, name, slot)?;
        wait(&app.notes, later, calls)?;
        app.noted(name, later, calls, value)?;
    }

    // Under the lock Linux changes a hash entry in place, with its timer.
    let guests: HashMap<u32, Session> = take(&mut app.object, "GUESTS")?;
    let seats: Array<Session> = take(&mut app.object, "SEATS")?;
    call(app, "arm", 23)?;
    sessions.update_locked(&10, &Session::new(8))?;
    guests.update_locked(&10, &Session::new(8))?;
    seats.set_locked(0, &Session::new(8))?;
    wait(&app.notes, 24, 1)?;
    app.noted("the timer after a locked update", 24, 1, 8)?;
    thread::sleep(LATER);
    for (slot, calls) in [(1, 0), (4, 0), (6, 3), (25, 0)] {
        assert_eq!(app.notes.count(slot)?, calls, "slot {slot}");
    }
    Ok(())
}

fn queues(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    load(app, "queue")?;
    app.program("queue")?
        .test_run(&synthetic(), &mut [0; 128])?;
    app.passed("queue", 11, 1)?;
    wait(&app.notes, 12, 1)?;
    app.noted("the queued work", 12, 1, 4 << 2 | 1 << 1 | 1)?;

    let link = app.install(Hook::Function(TEST, btf), "soon")?;
    app.program("soon")?.run(&mut [])?;
    drop(link);
    app.passed("soon", 13, 1)?;
    for (name, slot) in [("work on a signal", 14), ("work on a resume", 15)] {
        wait(&app.notes, slot, 1)?;
        app.noted(name, slot, 1, 1)?;
    }
    Ok(())
}

/// Change entries of a map in every way that takes the locks of the values.
fn several<K: Plain + PartialEq + From<u8>>(map: &HashMap<K, Totals>) -> Result<()> {
    let [one, two] = [K::from(1), K::from(2)];
    let missing = map.replace_locked(&one, &Totals::new(1, 1));
    assert_eq!(
        missing.err().map(|error| error.kind()),
        Some(ErrorKind::NotFound)
    );
    for round in 1..=2 {
        map.update_many_locked(&[(one, Totals::new(round, 10)), (two, Totals::new(round, 20))])?;
        assert_eq!(map.get_locked(&two)?.numbers(), (round, 20));
    }
    map.replace_locked(&one, &Totals::new(3, 30))?;
    assert_eq!(map.take_locked(&one)?.numbers(), (3, 30));
    assert!(map.get(&one).is_err());
    assert_eq!(map.take_locked(&two)?.numbers(), (2, 20));
    Ok(())
}

fn locks(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let total: Array<Totals> = take(&mut app.object, "TOTAL")?;
    let ports: HashMap<u16, Totals> = take(&mut app.object, "BY_PORT")?;
    let peers: HashMap<u32, Totals> = take(&mut app.object, "BY_PEER")?;
    load(app, "locked")?;
    app.program("locked")?
        .test_run(&synthetic(), &mut [0; 128])?;
    app.passed("locked", 16, 1)?;
    assert_eq!(total.get_locked(0)?.numbers(), (2, 160));
    ports.update_locked(&80, &Totals::new(3, 300))?;
    assert_eq!(ports.get_locked(&80)?.numbers(), (3, 300));
    peers.update_locked(&7, &Totals::new(4, 400))?;
    assert_eq!(peers.get_locked(&7)?.numbers(), (4, 400));
    several(&ports)?;
    several(&peers)?;
    total.set_all_locked(&[Totals::new(5, 500)])?;
    assert_eq!(total.get_all_locked()?[0].numbers(), (5, 500));

    // The two numbers belong together in every copy that the lock guards.
    total.set_locked(0, &Totals::new(0, 0))?;
    load(app, "contend")?;
    let program = app.program("contend")?;
    thread::scope(|scope| -> Result<()> {
        let workers = [(); 2].map(|()| {
            scope.spawn(|| {
                (0..RUNS).try_for_each(|_| {
                    program
                        .test_run(&synthetic(), &mut [0; 128])
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                })
            })
        });
        while !workers.iter().all(thread::ScopedJoinHandle::is_finished) {
            let now = total.get_locked(0)?;
            assert_eq!(now.bytes, u64::from(now.packets) * 60);
        }
        for worker in workers {
            worker.join().expect("the worker returns its errors")?;
        }
        Ok(())
    })?;
    assert_eq!(
        total.get_locked(0)?.numbers(),
        (2 * RUNS, 120 * u64::from(RUNS))
    );

    let link = app.install(Hook::Function(TEST, btf), "resilient")?;
    app.program("resilient")?.run(&mut [])?;
    drop(link);
    app.passed("resilient", 17, 1)?;

    let used: HashMap<u32, Usage> = take(&mut app.object, "USED")?;
    let link = app.install(Hook::RawTracePoint("sys_enter"), "everywhere")?;
    fs::metadata("/")?;
    drop(link);
    assert!(used.get(&2)?.calls > 0);
    let plain = used.get_locked(&2).err().ok_or("this is no `SpinLock`")?;
    assert_eq!(plain.raw_os_error(), Some(libc::EINVAL));
    let value = used.get(&2)?;
    for refused in [
        used.take_locked(&2).map(drop),
        used.replace_locked(&2, &value),
        used.update_many_locked(&[(2, value)]).map_err(Into::into),
    ] {
        let error = refused.err().ok_or("this is no `SpinLock`")?;
        assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
    }

    let link = app.install(Hook::BtfTracePoint("cgroup_mkdir", btf), "grouped")?;
    let group = Path::new("/sys/fs/cgroup/rsl-timers");
    fs::create_dir(group)?;
    drop(link);
    fs::remove_dir(group)?;
    app.passed("grouped", 18, 1)
}

/// The kernel accepts an inner map only with the same timers and locks as
/// the one that the outer map was declared with.
fn inner(app: &mut App) -> Result<()> {
    let shard = app.object.inner_map("SHARDS")?;
    let shards: Descriptors<u32> = take(&mut app.object, "SHARDS")?;
    shards.insert(&1, &shard, Update::Any)?;
    call(app, "nested", 19)?;
    wait(&app.notes, 20, 1)?;
    app.noted("the timer of an inner map", 20, 1, 40 << 1 | 1)
}

/// A pinned map is used again only if its timers and locks are the same.
fn pins(image: &Image<'_>, btf: &Btf<'_>) -> Result<()> {
    let mut plan = image.bind_for(&Globals::default(), btf)?;
    let path = Path::new("/sys/fs/bpf/timers");
    plan.map_pin_path("SESSIONS", path)?;
    let first = plan.load()?;
    let again = plan.load()?;
    let id = |object: &Object| object.map("SESSIONS").map(MapData::id);
    assert_eq!(id(&first), id(&again));
    fs::remove_file(path)?;

    // The widths are the same, but only one of the two has a timer.
    for (pinned, wanted) in [("PLAIN", "SESSIONS"), ("SESSIONS", "PLAIN")] {
        first.map(pinned).ok_or("missing map")?.pin(path)?;
        let mut plan = image.bind_for(&Globals::default(), btf)?;
        plan.map_pin_path(wanted, path)?;
        let error = plan.load().err().ok_or("a map with other fields")?;
        let error = error.to_string();
        assert!(error.contains("fields that belong to Linux"), "{error}");
        fs::remove_file(path)?;
    }
    Ok(())
}

/// Linux stops timers when the host has no handle to their map any more.
fn leave(mut app: App) -> Result<()> {
    call(&mut app, "abandon", 21)?;
    let App { object, notes, .. } = app;
    drop(object);
    thread::sleep(LATER);
    assert_eq!(notes.count(22)?, 0);
    Ok(())
}
