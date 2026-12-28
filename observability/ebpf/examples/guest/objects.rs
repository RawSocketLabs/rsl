//! Run the programs of the object `objects`, which allocate memory and keep
//! it in maps, and share memory of this process with one of them.

use std::fs;
use std::io;
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{MapData, Object, Storage, Update, take};
use rsl_ebpf::program::Hook;
use rsl_ebpf::{Kept, Owned, Plain, UserPage};

use super::Result;
use super::helpers::App;
use super::packets::{cgroups, synthetic};
use super::timers::{call, load};

/// What a program and this process share.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Counts {
    hits: u64,

    limit: u64,
}

/// The value of `THREADS`.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Thread {
    calls: u64,

    counts: UserPage<Counts>,

    note: Kept<Owned<Counts>>,
}

/// Memory that stays in one page.
#[repr(C, align(16))]
struct Shared {
    hits: AtomicU64,

    limit: AtomicU64,
}

static SHARED: Shared = Shared {
    hits: AtomicU64::new(0),
    limit: AtomicU64::new(9),
};

pub(super) fn run() -> Result<()> {
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let bytes = fs::read("/objects.o")?;
    let image = Image::parse(&bytes)?;
    cgroups()?;
    let mut app = App::load("objects", &image.bind_for(&Globals::default(), &btf)?)?;

    // Twice, so that a program also finds what an earlier run left.
    for calls in 1..=2 {
        for (name, slot) in [
            ("lists", 0),
            ("between", 1),
            ("trees", 2),
            ("pointers", 3),
            ("copies", 4),
            ("nested", 5),
            ("groups", 7),
        ] {
            if calls == 1 {
                load(&mut app, name)?;
            }
            let program = app.program(name)?;
            if name == "trees" {
                program.test_run(&synthetic(), &mut [0; 128])?;
            } else {
                program.run(&mut [])?;
            }
            app.passed(name, slot, calls)?;
        }
    }
    let link = app.install(Hook::BtfTracePoint("sched_process_fork", &btf), "forked")?;
    thread::spawn(|| {}).join().map_err(|_| "a thread")?;
    drop(link);
    app.passed("forked", 6, 1)?;
    share(&mut app)?;
    pins(&image, &btf)
}

/// Open the calling thread.
fn this_thread() -> Result<OwnedFd> {
    // SAFETY: The call takes only integers.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, libc::getpid(), 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }

    // SAFETY: The kernel just returned this descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(i32::try_from(fd)?) })
}

fn share(app: &mut App) -> Result<()> {
    let threads: Storage<Thread> = take(&mut app.object, "THREADS")?;
    let thread = this_thread()?;
    let counts = UserPage::at(NonNull::from(&SHARED).cast::<Counts>());
    let value = Thread {
        calls: 5,
        counts,
        note: Kept::new(),
    };

    // Without a promise about the address the loader refuses it, whatever
    // type the caller names.
    let refused = |result: io::Result<()>| result.is_err_and(|e| e.to_string().contains("share"));
    assert!(refused(threads.set(&thread, &value, Update::Any)));
    let bytes = threads.typed::<[u64; 3]>()?;
    assert!(refused(bytes.set(&thread, &[0, 4096, 0], Update::Any)));
    let path = Path::new("/sys/fs/bpf/threads");
    threads.map().pin(path)?;
    let opened: Storage<[u64; 3]> = rsl_ebpf::loader::typed_pin(path)?;
    fs::remove_file(path)?;
    assert!(refused(opened.set(&thread, &[0, 4096, 0], Update::Any)));

    // SAFETY: The memory is static and has the layout of `Counts`, and only
    // atomic operations use it.
    unsafe { threads.share(&thread, &value, Update::Any)? };
    call(app, "sharing", 8)?;
    assert_eq!(SHARED.hits.load(Ordering::Relaxed), 2);

    // The host never sees where the memory is or what the pointer holds.
    let raw = bytes.get(&thread)?;
    assert_eq!(raw, [6, 0, 0]);
    threads.delete(&thread)?;
    Ok(())
}

/// A pinned map with objects works again with the same object file only.
fn pins(image: &Image<'_>, btf: &Btf<'_>) -> Result<()> {
    let mut plan = image.bind_for(&Globals::default(), btf)?;
    let (jobs, cache) = (
        Path::new("/sys/fs/bpf/backlog"),
        Path::new("/sys/fs/bpf/cache"),
    );
    plan.map_pin_path("BACKLOG", jobs)?;
    plan.map_pin_path("CACHE", cache)?;
    let spare = Path::new("/sys/fs/bpf/spare");
    plan.map_pin_path("SPARE", spare)?;
    let mut first = plan.load()?;
    let mut again = plan.load()?;
    let id = |object: &Object| object.map("BACKLOG").map(MapData::id);
    assert_eq!(id(&first), id(&again));

    // One load puts a job into the list, and the other takes it out.
    for (object, name) in [(&mut first, "lists"), (&mut again, "between")] {
        let program = object.program_mut(name).ok_or("missing program")?;
        program.load()?;
        program.fd()?.run(&mut [])?;
    }

    // The maps of two loads do not work together.
    fs::remove_file(cache)?;
    let other = image.bind_for(&Globals::default(), btf)?.load()?;
    other.map("CACHE").ok_or("missing map")?.pin(cache)?;
    let error = plan.load().err().ok_or("maps of two loads")?.to_string();
    assert!(error.contains("different loads"), "{error}");
    fs::remove_file(cache)?;
    fs::remove_file(jobs)?;
    fs::remove_file(spare)?;
    Ok(())
}
