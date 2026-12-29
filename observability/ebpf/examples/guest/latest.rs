//! Check what Linux 7.4 added with the programs of the object `latest`.

use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::num::NonZeroU64;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use rsl_ebpf::Stream;
use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::inspect::{self, Attachment};
use rsl_ebpf::loader::Object;
use rsl_ebpf::program::{Anchor, AttachOptions, Hook, Link, Position, ProgramError};

use super::helpers::{App, member};
use super::packets::{cgroups, enable};
use super::raw::{STARTED, inside};
use super::resources::call;
use super::structures::{attach, connect, wait, window};
use super::{Result, group_id, mount, part, unsupported};

const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;

/// `SCX_EXIT_UNREG`.
const DROPPED: u64 = 64;

/// The option that the programs put into every header.
const OPTION: u64 = 0xc804_abcd;

const TEXT: &str = "from the program\n";

/// A test with programs of the object.
type Test = fn(&mut App, &Btf<'_>) -> Result<()>;

pub(super) fn run() -> Result<()> {
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    match btf.unique_struct("bpf_tcp_ops") {
        Ok(_) => {}
        Err(rsl_ebpf::btf::Error::Missing) => {
            writeln!(io::stdout(), "not tested before Linux 7.4: what it added")?;
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    }

    enable(c"lo")?;
    cgroups()?;
    let bytes = fs::read("/latest.o")?;
    let image = Image::parse(&bytes)?;
    let receiver = UdpSocket::bind((LOCAL, 0))?;
    let mut shallow = Globals::default();
    shallow.set("DEPTH", 3u64)?;
    shallow.set("PORT", u32::from(receiver.local_addr()?.port()))?;
    let mut deep = Globals::default();
    deep.set("DEPTH", 9u64)?;
    let plan = image.bind_for(&shallow, &btf)?;
    let mut app = App::load("latest", &plan)?;
    part("latest: follow", || follow(&mut app, plan.load()?))?;
    part("latest: readers", || readers(&mut app))?;

    let mut deep = App::load("latest", &image.bind_for(&deep, &btf)?)?;
    match leave(&mut app, &mut deep) {
        Err(error) if unsupported(&*error) => {
            writeln!(io::stdout(), "not tested on this processor: unwinding")?;
        }
        done => done?,
    }

    part("latest: member", || {
        member(|group| connections(&mut app, &btf, group))
    })?;
    part("latest: segments", || segments(&mut app, &btf))?;
    part("latest: namespaces", || namespaces(&mut app, &btf))?;
    part("latest: labels", || labels(&mut app, &btf))?;
    part("latest: names", || names(&mut app, &btf))?;
    call(&mut app, "sends")?;
    app.passed("send", 26, 1)?;
    receiver.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut text = [0; 16];
    let (length, _) = receiver.recv_from(&mut text)?;
    assert_eq!(&text[..length], b"kernel");
    part("latest: groups", || groups(&mut app))?;
    for (test, run) in [
        ("a scheduler that waits for user space", lazy as Test),
        ("a scheduler with the kernel's numbers", places),
    ] {
        match run(&mut app, &btf) {
            Err(error) if unsupported(&*error) => {
                writeln!(io::stdout(), "not tested on this processor: {test}")?;
            }
            done => done?,
        }
    }
    writeln!(io::stdout(), "what Linux 7.4 added works")?;
    Ok(())
}

/// Read what a program writes through files.
fn follow(app: &mut App, mut other: Object) -> Result<()> {
    let program = app.object.program_mut("speaks").ok_or("missing program")?;
    program.load()?;
    let program = program.fd()?;

    // One reader waits for the text.
    let mut waiting = program.follow(Stream::Output)?;
    let reader = thread::spawn(move || {
        let mut text = vec![0; 64];
        let length = waiting.read(&mut text)?;
        text.truncate(length);
        Ok::<_, io::Error>(text)
    });
    thread::sleep(Duration::from_millis(50));
    assert!(!reader.is_finished(), "nothing to read yet");
    program.run(&mut [])?;
    let text = reader.join().map_err(|_| "the reader panicked")??;
    assert_eq!(text, TEXT.as_bytes());

    // Another never waits.
    let mut polled = program.follow_nonblocking(Stream::Output)?;
    let mut text = [0; 64];
    let empty = polled.read(&mut text).map_err(|error| error.kind());
    assert_eq!(empty, Err(io::ErrorKind::WouldBlock));
    program.run(&mut [])?;
    let length = polled.read(&mut text)?;
    assert_eq!(&text[..length], TEXT.as_bytes());

    // The text ends with the program.
    let program = other.program_mut("speaks").ok_or("missing program")?;
    program.load()?;
    let program = program.fd()?;
    program.run(&mut [])?;
    let mut file = program.follow(Stream::Output)?;
    drop(other);
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    assert_eq!(text, TEXT);
    writeln!(io::stdout(), "files with the text of programs work")?;
    Ok(())
}

/// Functions that Linux calls when the present readers are done.
fn readers(app: &mut App) -> Result<()> {
    call(app, "waits")?;
    app.passed("waits", 0, 1)?;
    wait("the readers", || {
        Ok(app.notes.count(1)? >= 3 && app.notes.count(2)? >= 1)
    })?;
    app.noted("a callback that asks for another", 1, 3, 3 << 8)?;
    app.noted("a callback after those that sleep", 2, 1, 1)
}

/// The closure ends in the first application, and is left in the other.
fn leave(shallow: &mut App, deep: &mut App) -> Result<()> {
    for (app, expected) in [(shallow, 0x1_0004), (deep, 0x101_0012)] {
        let program = app.object.program_mut("leaves").ok_or("missing program")?;
        program.load()?;
        assert_eq!(program.fd()?.run(&mut [])?, expected);
    }
    writeln!(io::stdout(), "leaving a closure works")?;
    Ok(())
}

/// The ID of the structure that a link has registered for a cgroup.
fn registered(link: &Link, group: u64) -> Result<u32> {
    match link.info()?.attachment {
        Attachment::Structure { map, cgroup } if cgroup == NonZeroU64::new(group) => Ok(map),
        other => Err(format!("not a structure for the group {group}: {other:?}").into()),
    }
}

/// Programs for the connections of a cgroup.
fn connections(app: &mut App, btf: &Btf<'_>, group: &File) -> Result<()> {
    const KIND: &str = "bpf_tcp_ops";
    let number = group_id(group)?;
    let watch = app
        .object
        .struct_ops("WATCH", btf)?
        .attach_to(group, &AttachOptions::new())?;
    let old = inspect::attached_structures(group.as_fd(), KIND, btf)?;
    let revision = old.revision.ok_or("the list has no revision")?;
    let options = AttachOptions::new()
        .position(Position::Before(Anchor::Link(&watch)))
        .revision(revision.get());
    let hurry = app.object.struct_ops("HASTE", btf)?;
    let haste = hurry.attach_to(group, &options)?;

    // The list has changed since.
    let dawdle = app.object.struct_ops("LEISURE", btf)?;
    let stale = match dawdle.attach_to(group, &options) {
        Err(ProgramError::Io(error)) => error.raw_os_error(),
        other => return Err(format!("attached to an older list: {other:?}").into()),
    };
    assert_eq!(stale, Some(libc::ESTALE));

    let maps = [registered(&haste, number)?, registered(&watch, number)?];
    let list = inspect::attached_structures(group.as_fd(), KIND, btf)?;
    assert_eq!(list.maps, maps);
    assert_ne!(list.revision, old.revision);
    let working = inspect::effective_structures(group.as_fd(), KIND, btf)?;
    assert_eq!(working, maps);
    assert_eq!(inspect::map(maps[0])?.spec().name, b"HASTE");

    let listener = TcpListener::bind((LOCAL, 0))?;
    let address = listener.local_addr()?;
    let mut client = TcpStream::connect(address)?;
    let (mut server, _) = listener.accept()?;
    assert_eq!(number_of(client.as_fd(), libc::SO_PRIORITY)?, 5);

    // The program wants eight bytes before the reader wakes up.
    client.write_all(b"four")?;
    assert!(!readable(&server, 200)?, "four bytes are enough");
    client.write_all(b"more")?;
    assert!(readable(&server, 5000)?, "eight bytes are not enough");
    let mut text = [0; 8];
    server.read_exact(&mut text)?;
    assert_eq!(&text, b"fourmore");
    server.write_all(b"answer")?;
    client.read_exact(&mut text[..6])?;
    drop((client, server));

    dropped(&listener)?;
    wait("the callbacks for connections", || {
        for slot in [5, 11, 12, 13, 15, 16, 17, 18, 19] {
            if app.notes.count(slot)? == 0 {
                return Ok(false);
            }
        }
        Ok(true)
    })?;
    assert_eq!(app.notes.value(3)?, 50, "what the program before chose");
    assert_eq!(app.notes.value(4)?, 0, "nobody was asked before");
    for (slot, name) in [
        (6, "calling"),
        (7, "listening"),
        (8, "called"),
        (9, "answered"),
        (10, "late"),
        (11, "travelled"),
        (14, "repeated"),
        (16, "measuring"),
        (17, "writing"),
        (18, "arrived"),
        (19, "taken"),
    ] {
        assert!(app.notes.count(slot)? > 0, "{name} never ran");
        app.clean(name, slot)?;
    }
    assert_eq!(app.notes.value(12)?, 1);
    assert_eq!(app.notes.value(15)?, OPTION);

    // Another structure takes the same place.
    haste.replace(&dawdle)?;
    let maps = [registered(&haste, number)?, maps[1]];
    assert_eq!(inspect::map(maps[0])?.spec().name, b"LEISURE");
    let list = inspect::attached_structures(group.as_fd(), KIND, btf)?;
    assert_eq!(list.maps, maps);
    drop(TcpStream::connect(
        TcpListener::bind((LOCAL, 0))?.local_addr()?,
    )?);
    assert_eq!(app.notes.value(3)?, 60, "what the new program chose");

    drop((haste, watch));
    let list = inspect::attached_structures(group.as_fd(), KIND, btf)?;
    assert_eq!(list.maps, [0u32; 0]);
    writeln!(io::stdout(), "programs for the connections of a group work")?;
    Ok(())
}

/// Read a number from the options of a socket.
fn number_of(socket: BorrowedFd<'_>, option: i32) -> Result<i32> {
    let mut value = 0i32;
    let mut size = libc::socklen_t::try_from(size_of_val(&value))?;

    // SAFETY: The integer is live and its size is passed.
    let status = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            option,
            (&raw mut value).cast(),
            &raw mut size,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(value)
}

/// Wait until a socket has enough to read, but not longer than this.
fn readable(socket: &TcpStream, milliseconds: i32) -> Result<bool> {
    let mut poll = libc::pollfd {
        fd: socket.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };

    // SAFETY: There is one live entry.
    match unsafe { libc::poll(&raw mut poll, 1, milliseconds) } {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(io::Error::last_os_error().into()),
    }
}

/// Call a listener that takes no more calls, so that Linux has to repeat the
/// request.
fn dropped(listener: &TcpListener) -> Result<()> {
    // SAFETY: This only makes the queue of the live socket shorter.
    if unsafe { libc::listen(listener.as_raw_fd(), 0) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let address: SocketAddr = listener.local_addr()?;
    let first = TcpStream::connect(address)?;
    let second = TcpStream::connect_timeout(&address, Duration::from_secs(2));
    assert!(second.is_err(), "the queue of the listener has more places");
    drop(first);
    Ok(())
}

/// Congestion control that says how many segments to send at once.
fn segments(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let link = attach(app, "SIZED", btf)?;
    window(&mut connect("rsl_sized")?)?;
    drop(link);
    assert!(app.notes.count(20)? > 0, "never asked for segments");
    app.clean("segments", 20)
}

/// Make a namespace, leave it and let it end.
fn namespaces(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let links = [
        app.install(Hook::Lsm("namespace_init", btf), "made")?,
        app.install(Hook::Lsm("namespace_install", btf), "entered")?,
        app.install(Hook::Lsm("namespace_free", btf), "freed")?,
    ];
    let before = File::open("/proc/self/ns/uts")?;
    let there = thread::spawn(move || {
        // SAFETY: These change only the names that this thread sees.
        unsafe {
            if libc::unshare(libc::CLONE_NEWUTS) != 0
                || libc::setns(before.as_raw_fd(), libc::CLONE_NEWUTS) != 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    });
    there.join().map_err(|_| "the thread panicked")??;
    drop(links);
    app.passed("made", 21, 1)?;
    app.passed("entered", 22, 1)?;

    // Linux tells of the end only if a security module keeps data for each
    // namespace. None of this kernel does, so attaching is all there is to see.
    assert_eq!(app.notes.count(23)?, 0);
    Ok(())
}

/// A new file has its label from the start.
fn labels(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    fs::create_dir_all("/files")?;
    mount(c"tmpfs", c"/files")?;
    let link = app.install(Hook::Lsm("inode_init_security", btf), "labelled")?;
    fs::write("/files/new", b"")?;
    drop(link);
    app.passed("labelled", 24, 1)?;
    let mut label = [0u8; 16];

    // SAFETY: Both names end in a zero byte, and the buffer has this size.
    let length = unsafe {
        libc::getxattr(
            c"/files/new".as_ptr(),
            c"security.bpf.rsl".as_ptr(),
            label.as_mut_ptr().cast(),
            label.len(),
        )
    };
    let length = usize::try_from(length).map_err(|_| io::Error::last_os_error())?;
    assert_eq!(&label[..length], b"from bpf");
    Ok(())
}

/// A program sees by which name another one starts.
fn names(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let link = app.install(Hook::Lsm("bprm_check_security", btf), "starts")?;
    Command::new(env::current_exe()?).arg(STARTED).output()?;
    drop(link);
    app.passed("starts", 25, 1)
}

/// Functions about the cgroup of the caller.
fn groups(app: &mut App) -> Result<()> {
    fs::write("/sys/fs/cgroup/cgroup.subtree_control", "+memory")?;
    inside(|| {
        // The program can only take back what the group used.
        fs::write("/tmp-latest", vec![1; 4 << 20])?;
        call(app, "reclaims")?;
        call(app, "processors")
    })?;
    fs::write("/sys/fs/cgroup/cgroup.subtree_control", "-memory")?;
    fs::remove_file("/tmp-latest")?;
    app.passed("reclaim", 27, 1)?;
    writeln!(io::stdout(), "taken back: {}", app.notes.value(28)?)?;
    app.noted("processors", 29, 1, 2)
}

/// Wait until no scheduler of a program runs.
fn ended() -> Result<()> {
    wait("the end of the scheduler", || {
        Ok(fs::read_to_string("/sys/kernel/sched_ext/state")?.trim() == "disabled")
    })
}

/// Tasks that go on until they return to user space, and one that comes back
/// to be placed again.
fn lazy(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let structure = app.object.struct_ops("LAZY", btf)?;
    let link = structure
        .attach()
        .map_err(|error| format!("attaching LAZY: {error}"))?;
    let program = app.object.program_mut("again").ok_or("missing program")?;
    program.load()?;
    app.program("again")?.associate(&structure)?;
    let start = Instant::now();
    while app.notes.count(31)? == 0 {
        if start.elapsed() > Duration::from_secs(20) {
            return Err("no task was placed again".into());
        }
        thread::scope(|scope| {
            for _ in 0..6 {
                scope.spawn(|| {
                    let start = Instant::now();
                    while start.elapsed() < Duration::from_millis(50) {
                        std::hint::spin_loop();
                    }
                });
            }
            for _ in 0..20 {
                app.program("again")?.run(&mut [])?;
                thread::sleep(Duration::from_millis(1));
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
    }
    drop(link);
    ended()?;
    assert!(app.notes.count(30)? > 0 && app.notes.count(34)? > 0);
    assert_eq!(app.notes.value(30)?, 2, "processors of a group");
    app.clean("marking a task", 32)?;
    app.noted("the end of LAZY", 33, 1, DROPPED)
}

fn places(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let link = attach(app, "ORDERED", btf)?;
    drop(link);
    ended()?;
    app.passed("look", 35, 1)?;
    app.noted("the end of ORDERED", 36, 1, DROPPED)
}
