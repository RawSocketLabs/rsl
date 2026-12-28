//! Let the schedulers of the object `schedulers` run the guest's tasks.

use std::fs;
use std::hint;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::thread;
use std::time::{Duration, Instant};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;

use super::helpers::App;
use super::packets::cgroups;
use super::raw::inside;
use super::structures::{attach, set, wait};
use super::{Result, unsupported};

/// `SCX_EXIT_UNREG`.
const DROPPED: u64 = 64;

/// `SCX_EXIT_ERROR_BPF`.
const FAILED: u64 = 1025;

/// `SCX_EXIT_PARENT_KILL`.
const KILLED: u64 = 69;

/// A test with programs of the object.
type Test = fn(&mut App, &Btf<'_>) -> Result<()>;

pub(super) fn run() -> Result<()> {
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let object = fs::read("/schedulers.o")?;
    let plan = Image::parse(&object)?.bind_for(&Globals::default(), &btf)?;
    cgroups()?;
    let mut app = App::load("schedulers", &plan)?;
    for (test, run) in [
        ("a scheduler that dispatches", working as Test),
        ("a scheduler with queues for nodes", nodes),
        ("nested schedulers", nested),
    ] {
        // Some kernels for riscv64 refuse every function that dispatches.
        let expected = cfg!(target_arch = "riscv64") || test == "nested schedulers";
        match run(&mut app, &btf) {
            Err(error) if expected && unsupported(&*error) => {
                writeln!(io::stdout(), "not tested on this processor: {test}")?;
            }
            done => done?,
        }
    }
    Ok(())
}

/// A scheduler of its own object, which ends with an error.
fn working(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let structure = app.object.struct_ops("WORKING", btf)?;
    let link = structure
        .attach()
        .map_err(|error| format!("attaching WORKING: {error}"))?;
    for name in ["again", "again_here", "fail"] {
        let program = app.object.program_mut(name).ok_or("missing program")?;
        program.load()?;
        app.program(name)?.associate(&structure)?;
    }
    // Work goes on until a task came back because its processor was lost.
    // Linux counts tasks that end too, but does not hand those over.
    let start = Instant::now();
    while app.notes.count(35)? == 0 || app.notes.count(37)? == 0 {
        if start.elapsed() > Duration::from_secs(20) {
            return Err("no waiting task came back from a lost processor".into());
        }
        load()?;
    }
    placed_again(app, "again")?;
    placed_again(app, "again_here")?;
    app.program("fail")?.run(&mut [])?;
    ended()?;
    drop(link);

    app.passed("queues", 0, 1)?;
    app.passed("machine", 1, 1)?;
    if app.notes.value(9)? > 1 {
        return Err("the answer of scx_bpf_task_running is not a bool".into());
    }
    for (slot, name) in [(2, "select"), (4, "inspect"), (10, "rearrange")] {
        steady(app, name, slot)?;
    }
    for (slot, name) in [
        (3, "an idle processor"),
        (6, "the older insertion by time"),
        (8, "a kick"),
        (11, "work"),
        (12, "no work"),
        (13, "a cancelled insertion"),
        (16, "a lost processor"),
    ] {
        happened(app, name, slot)?;
    }
    for (slot, name) in [
        (5, "insertion by time"),
        (7, "insertion"),
        (14, "a move"),
        (15, "a move by time"),
    ] {
        happened(app, name, slot)?;
        if app.notes.value(slot)? != 1 {
            return Err(format!("{name} failed").into());
        }
    }
    app.noted("fail", 18, 1, 1)?;
    app.noted("report", 19, 1, 1)?;
    app.noted("the texts at the end", 20, 1, 3)?;
    app.noted("the kind of end", 21, 1, FAILED)
}

/// Run a program that asks for tasks to be placed again, until one is.
fn placed_again(app: &App, name: &str) -> Result<()> {
    let before = app.notes.count(17)?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        let busy = thread::spawn(|| load().map_err(|error| error.to_string()));
        while !busy.is_finished() {
            // Nothing else causes this, so the first time is no accident.
            // Linux ends a scheduler that does it to one task too often.
            if app.notes.count(17)? == before {
                app.program(name)?.run(&mut [])?;
            }
            thread::sleep(Duration::from_millis(1));
        }
        busy.join().map_err(|_| "the work panicked")??;
        if app.notes.count(17)? > before {
            writeln!(io::stdout(), "{name} placed tasks again")?;
            return Ok(());
        }
    }
    Err(format!("{name} placed no task again").into())
}

fn nodes(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let ends = app.notes.count(21)?;
    let link = attach(app, "NODES", btf)?;
    load()?;
    drop(link);
    ended()?;
    steady(app, "nearest", 22)?;
    app.noted("the kind of end", 21, ends + 1, DROPPED)
}

/// A scheduler for one cgroup below one for the rest, which ends it.
fn nested(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let ends = app.notes.count(21)?;
    let outer = app.object.struct_ops("OUTER", btf)?;
    let link = outer
        .attach()
        .map_err(|error| format!("attaching OUTER: {error}"))?;
    let program = app.object.program_mut("take_back");
    program.ok_or("missing program")?.load()?;
    app.program("take_back")?.associate(&outer)?;
    inside(|| {
        // Linux numbers a cgroup like its directory.
        let group = fs::metadata("/sys/fs/cgroup/inside")?.ino();
        set(app, "INNER", "sub_cgroup_id", group.into())?;
        let inner = attach(app, "INNER", btf)?;
        load()?;
        app.program("take_back")?.run(&mut [])?;
        wait("the end of the inner scheduler", || {
            Ok(app.notes.count(32)? > 0)
        })?;
        load()?;
        drop(inner);
        Ok(())
    })?;
    drop(link);
    ended()?;

    app.noted("reverse", 23, 1, 1)?;
    app.passed("numbers", 24, 1)?;
    app.passed("hand_over", 25, 1)?;
    steady(app, "here", 26)?;
    for (slot, name) in [
        (27, "a task of the inner scheduler"),
        (28, "a task in its queue"),
        (29, "a right in effect"),
    ] {
        happened(app, name, slot)?;
    }
    steady(app, "own", 30)?;
    app.passed("expel", 31, 1)?;
    app.noted("killed", 32, 1, KILLED << 1 | 1)?;
    app.noted("dismiss", 33, 1, 1)?;
    app.noted("the kind of end", 21, ends + 1, DROPPED)
}

/// Require that a program ran and that no run of it failed.
fn steady(app: &App, name: &str, slot: u32) -> Result<()> {
    happened(app, name, slot)?;
    if app.notes.count(slot + 32)? > 0 {
        app.clean(name, slot + 32)?;
    }
    app.clean(name, slot)
}

fn happened(app: &App, name: &str, slot: u32) -> Result<()> {
    if app.notes.count(slot)? == 0 {
        return Err(format!("{name} never happened").into());
    }
    Ok(())
}

fn ended() -> Result<()> {
    wait("the end of the scheduler", || {
        Ok(fs::read_to_string("/sys/kernel/sched_ext/state")?.trim() == "disabled")
    })
}

/// Keep more threads busy than there are processors, with pauses, and take
/// the processors away from them now and then.
fn load() -> Result<()> {
    let cpus = thread::available_parallelism()?.get();
    thread::scope(|scope| {
        for _ in 0..4 * cpus {
            scope.spawn(|| {
                for _ in 0..20 {
                    spin(Duration::from_millis(3));
                    thread::sleep(Duration::from_millis(1));
                }
            });
        }
        let urgent = scope.spawn(|| {
            first_in_line()?;
            for _ in 0..10 {
                spin(Duration::from_millis(1));
                thread::sleep(Duration::from_millis(5));
            }
            Ok::<_, io::Error>(())
        });
        urgent.join().map_err(|_| "the urgent thread panicked")??;
        Ok(())
    })
}

fn spin(time: Duration) {
    let start = Instant::now();
    while start.elapsed() < time {
        hint::spin_loop();
    }
}

/// Move this thread to the class for real-time tasks. The C library of the
/// guest has no such function, so this makes the system call.
fn first_in_line() -> io::Result<()> {
    let priority: libc::c_int = 1;

    // SAFETY: `struct sched_param` is one integer, which lives through the
    // call. The call changes only this thread.
    let result = unsafe {
        libc::syscall(
            libc::SYS_sched_setscheduler,
            0,
            libc::SCHED_FIFO,
            &raw const priority,
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
