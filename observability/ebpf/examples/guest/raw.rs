//! Run the programs of the object `raw`, which call the helper functions that
//! no other guest program calls.

use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream, UdpSocket};
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{PerfArray, take};
use rsl_ebpf::program::{Counter, Hook, Route, Sampling};

use super::helpers::App;
use super::mount;
use super::netlink::{self, inject, listed};
use super::network::{NEW, attribute, check, routing};
use super::packets::{cgroups, enable, synthetic};
use super::structures::{connect, window};
use super::{Result, group_id, part};

/// The kernel's function for `sethostname(2)`.
const SET_NAME: &str = system_call!("sethostname");

/// Argument that makes this program say how Linux started it.
pub(super) const STARTED: &str = "started";

const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;
const TEST: &str = "bpf_fentry_test1";

/// What the program `execute` changes about this process. It fails without
/// the mark of a process that got privileges.
pub(super) fn started() -> Result<()> {
    // SAFETY: This reads one number that Linux gave the process.
    if unsafe { libc::getauxval(libc::AT_SECURE) } == 0 {
        return Err("started without the mark".into());
    }
    Ok(())
}

pub(super) fn run() -> Result<()> {
    let loopback = enable(c"lo")?;
    cgroups()?;
    fs::write("/sys/fs/cgroup/cgroup.procs", "0")?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let list = btf
        .structs_named("list_head")
        .next()
        .ok_or("missing list_head")?
        .id();
    let mut globals = Globals::default();
    globals.set("LIST", list)?;
    globals.set("ROOT", group_id(&File::open("/sys/fs/cgroup")?)?)?;
    let measured = measures()?;
    globals.set("MEASURED", u32::from(measured))?;
    let bytes = fs::read("/raw.o")?;
    let plan = Image::parse(&bytes)?.bind_for(&globals, &btf)?;
    let mut app = App::load("raw", &plan)?;
    part("raw: system", || system(&mut app, list))?;
    part("raw: tracing", || tracing(&mut app, &btf))?;
    part("raw: refuse", || refuse(&mut app))?;
    part("raw: events", || {
        events(&mut app, App::load("raw", &plan)?, &btf)
    })?;
    part("raw: sockets", || sockets(&mut app, &btf))?;
    part("raw: frames", || frames(&mut app))?;
    part("raw: classes", || classes(&mut app, loopback))?;
    part("raw: groups", || groups(&mut app, &btf))?;
    part("raw: execute", || execute(&mut app, &btf, measured))?;
    part("raw: acknowledge", || acknowledge(&mut app, &btf))?;
    part("raw: routes", || routes(&mut app))
}

/// Programs that run as part of a system call.
fn system(app: &mut App, list: u32) -> Result<()> {
    static TEXT: [u8; 8] = *b"in guest";
    let namespace = fs::metadata("/proc/self/ns/pid")?;
    let symbols = fs::read_to_string("/proc/kallsyms")?;
    let address = symbols
        .lines()
        .find(|line| line.split(' ').nth(2) == Some(TEST))
        .and_then(|line| line.split(' ').next())
        .ok_or("missing symbol")?;
    let values = [
        TEXT.as_ptr() as u64,
        namespace.dev(),
        namespace.ino(),
        list.into(),
        u64::from_str_radix(address, 16)?,
        0,
    ];
    let mut input = values.map(u64::to_ne_bytes).concat();
    for (name, slot) in [
        ("thread", 0),
        ("registers", 1),
        ("system", 2),
        ("viewed", 29),
    ] {
        let program = app.object.program_mut(name).ok_or("missing program")?;
        program
            .load()
            .map_err(|error| format!("loading {name}: {error}"))?;
        let input = if matches!(name, "thread" | "system") {
            &mut input[..]
        } else {
            &mut []
        };
        app.program(name)?.run(input)?;
        app.passed(name, slot, 1)?;
    }
    Ok(())
}

fn tracing(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let link = app.install(Hook::Iterator("task", btf), "tasks")?;
    let mut text = String::new();
    link.read()?.read_to_string(&mut text)?;
    app.passed("tasks", 3, 1)?;
    assert!(text.starts_with("(struct list_head){"), "{text}");

    let clocks: PerfArray = take(&mut app.object, "CLOCKS")?;
    clocks.count(Counter::CpuClock)?;
    let link = app.install(Hook::Function(TEST, btf), "counter")?;
    app.program("counter")?.run(&mut [])?;
    drop(link);
    app.passed("counter", 4, 1)?;

    let sampling = Sampling::period(Counter::TaskClock, 1_000_000)?;
    let link = app.install(Hook::PerfEvent(sampling), "sample")?;
    let start = Instant::now();
    while app.notes.count(5)? == 0 && start.elapsed() < Duration::from_secs(5) {
        std::hint::spin_loop();
    }
    drop(link);
    assert!(app.notes.count(5)? > 0, "no sample");
    always(app, "sample", 5)
}

/// Check that no call of a program failed, not only the last one.
fn always(app: &App, name: &str, slot: u32) -> Result<()> {
    if app.notes.count(slot + 32)? > 0 {
        app.clean(name, slot + 32)?;
    }
    app.clean(name, slot)
}

/// Put a program in place of a system call. Few distributions build Linux with
/// this option.
fn refuse(app: &mut App) -> Result<()> {
    if !fs::read_to_string("/proc/kallsyms")?.contains(" bpf_override_return\n") {
        writeln!(
            io::stdout(),
            "not tested without CONFIG_BPF_KPROBE_OVERRIDE: override_return"
        )?;
        return Ok(());
    }
    let name = fs::read_to_string("/proc/sys/kernel/hostname")?;
    let link = app.install(Hook::KProbe(SET_NAME), "refuse")?;

    // SAFETY: The name is live and its exact length is passed.
    let status = unsafe { libc::sethostname(c"changed".as_ptr(), 7) };
    let error = io::Error::last_os_error();
    drop(link);
    assert!(status != 0 && error.kind() == io::ErrorKind::ConnectionRefused);
    assert_eq!(fs::read_to_string("/proc/sys/kernel/hostname")?, name);
    app.noted("refuse", 30, 1, 0)
}

/// Programs that copy a packet which another part of Linux handles.
fn events(app: &mut App, mut other: App, btf: &Btf<'_>) -> Result<()> {
    let array: PerfArray = take(&mut app.object, "EVENTS")?;
    let mut events = array.events::<u64>(1)?;
    let frame = synthetic();
    app.frame("trusted", 19, &frame)?;
    let link = app.install(Hook::Function("eth_type_trans", btf), "received")?;
    app.program("trusted")?.test_run(&frame, &mut [0; 128])?;
    drop(link);
    app.clean("received", 6)?;

    // Linux can receive packets of its own meanwhile, such as those that
    // look for IPv6 routers.
    loop {
        let sample = events.read()?.ok_or("missing packet")?;
        assert_eq!(sample.event, 6);
        if sample.rest[..14] == frame[..14] {
            break;
        }
    }
    while events.read()?.is_some() {}

    let program = other.object.program_mut("passed");
    program.ok_or("missing program")?.load()?;
    let program = other.program("passed")?;
    let function = "passed";
    let link = app.install(Hook::BpfFunction { function, program }, "watched")?;
    program.test_run(&frame, &mut [0; 128])?;
    drop(link);
    other.noted("passed", 7, 1, 64)?;
    app.passed("watched", 8, 1)?;
    let sample = events.read()?.ok_or("missing packet")?;
    assert_eq!(sample.event, 8);
    assert_eq!(sample.rest[..20], frame[..20]);
    Ok(())
}

/// A port of this host as the C functions want it.
fn local(port: u16) -> Result<libc::sockaddr_in> {
    // SAFETY: Zeros are valid values for all fields.
    let mut address: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    address.sin_family = libc::sa_family_t::try_from(libc::AF_INET)?;
    address.sin_port = port.to_be();
    address.sin_addr.s_addr = u32::from_ne_bytes(LOCAL.octets());
    Ok(address)
}

/// Try to connect with multipath TCP. Nothing listens there.
fn multipath(port: u16) -> Result<()> {
    let address = local(port)?;

    // SAFETY: The address is live for the call and its size matches.
    let status = unsafe {
        let socket = check(libc::socket(
            libc::AF_INET,
            libc::SOCK_STREAM,
            libc::IPPROTO_MPTCP,
        ))?;
        let size = libc::socklen_t::try_from(size_of_val(&address))?;
        libc::connect(socket.as_raw_fd(), (&raw const address).cast(), size)
    };
    let error = io::Error::last_os_error();
    assert!(status != 0 && error.kind() == io::ErrorKind::ConnectionRefused);
    Ok(())
}

/// A TCP listener that waits for data before it makes a connection.
fn deferred(port: u16) -> Result<OwnedFd> {
    // SAFETY: The address and the value of the option are live for the calls
    // and their sizes match.
    unsafe {
        let socket = check(libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0))?;
        let fd = socket.as_raw_fd();
        let seconds = 30i32;
        let size = libc::socklen_t::try_from(size_of_val(&seconds))?;
        let value = (&raw const seconds).cast();
        if libc::setsockopt(fd, libc::IPPROTO_TCP, libc::TCP_DEFER_ACCEPT, value, size) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        let address = local(port)?;
        let size = libc::socklen_t::try_from(size_of_val(&address))?;
        if libc::bind(fd, (&raw const address).cast(), size) != 0 || libc::listen(fd, 1) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(socket)
    }
}

/// Sockets of each kind, as iterators see them.
fn sockets(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let _four = TcpListener::bind((LOCAL, 6001))?;
    let _six = TcpListener::bind((Ipv6Addr::LOCALHOST, 6002))?;
    let _datagram = UdpSocket::bind((Ipv6Addr::LOCALHOST, 6006))?;
    let _pair = UnixStream::pair()?;
    let _deferred = deferred(6004)?;
    let _client = TcpStream::connect((LOCAL, 6004))?;

    // The end that closes first remembers the connection for a while.
    let closed = TcpListener::bind((LOCAL, 6005))?;
    let client = TcpStream::connect((LOCAL, 6005))?;
    let (mut server, _) = closed.accept()?;
    drop(client);
    assert_eq!(server.read(&mut [0])?, 0);
    drop(server);

    let read = |app: &mut App, kind: &'static str, name| -> Result<()> {
        let link = app.install(Hook::Iterator(kind, btf), name)?;
        link.read()?.read_to_end(&mut Vec::new())?;
        Ok(())
    };
    read(app, "tcp", "streams")?;
    for (name, slot) in [
        ("TCP over IPv4", 9),
        ("TCP over IPv6", 10),
        ("request for a connection", 12),
        ("closed connection", 13),
    ] {
        app.passed(name, slot, 1)?;
    }
    read(app, "udp", "datagrams")?;
    app.noted("UDP over IPv6", 14, 1, 1)?;
    read(app, "unix", "locals")?;
    app.noted("local sockets", 15, app.notes.count(15)?.max(2), 1)?;

    read(app, "task_file", "files")?;
    let mut open = 0;
    for file in fs::read_dir("/proc/self/fd")? {
        let target = fs::read_link(file?.path()).unwrap_or_default();
        open += u64::from(target.to_string_lossy().starts_with("socket:"));
    }
    assert_eq!(app.notes.count(16)?, open);
    let kind = app.notes.value(16)?;
    assert!(kind == 1 || kind == 2, "{kind}");
    Ok(())
}

/// Programs for one packet at a time.
fn frames(app: &mut App) -> Result<()> {
    const COOKIES: &str = "/proc/sys/net/ipv4/tcp_syncookies";
    let frame = synthetic();
    app.frame("tunnel", 17, &frame)?;

    // The program needs the sum that only this kind of run brings. Linux
    // fails if it is wrong afterwards.
    let program = app.object.program_mut("summed").ok_or("missing program")?;
    program.load()?;
    let run = program.fd()?.test().frame(&frame).checksum();
    run.run(&mut [])?;
    app.passed("summed", 18, 1)?;

    // Send cookies at once and not only under load.
    let _listener = TcpListener::bind((LOCAL, 6001))?;
    fs::write(COOKIES, "2")?;
    let result = app.frame("cookies", 20, &frame);
    fs::write(COOKIES, "1")?;
    result?;
    Ok(())
}

/// Do something as a member of a class for traffic control.
fn classed(action: impl FnOnce() -> Result<()>) -> Result<()> {
    let path = Path::new("/tmp/classes");
    fs::create_dir(path)?;

    // SAFETY: All strings are terminated and live through the call.
    let status = unsafe {
        libc::mount(
            c"cgroup".as_ptr(),
            c"/tmp/classes".as_ptr(),
            c"cgroup".as_ptr(),
            0,
            c"net_cls".as_ptr().cast(),
        )
    };
    if status != 0 {
        let error = io::Error::last_os_error();
        return Err(format!("mounting the classes: {error}").into());
    }
    let group = path.join("raw");
    fs::create_dir(&group)?;
    fs::write(group.join("net_cls.classid"), "0x10002")?;
    fs::write(group.join("cgroup.procs"), "0")?;
    let result = action();
    fs::write(path.join("cgroup.procs"), "0")?;
    fs::remove_dir(group)?;

    // SAFETY: The string is terminated and lives through the call.
    if unsafe { libc::umount(c"/tmp/classes".as_ptr()) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    result
}

/// Do something as a member of a cgroup in the topmost one.
pub(super) fn inside(action: impl FnOnce() -> Result<()>) -> Result<()> {
    let path = Path::new("/sys/fs/cgroup/inside");
    fs::create_dir(path)?;
    fs::write(path.join("cgroup.procs"), "0")?;
    let result = action();
    fs::write("/sys/fs/cgroup/cgroup.procs", "0")?;
    fs::remove_dir(path)?;
    result
}

/// A datagram with a class from its cgroup and one from its route.
fn classes(app: &mut App, loopback: NonZeroU32) -> Result<()> {
    const NEW_ROUTE: u16 = 24;
    const DESTINATION: u16 = 1;
    const INTERFACE: u16 = 4;
    const FLOW: u16 = 11;
    let target = Ipv4Addr::new(10, 77, 0, 1);

    // struct rtmsg: IPv4, 16 bits of the address, the main table, made by an
    // administrator, for a directly connected network.
    let mut body = vec![2, 16, 0, 0, 254, 4, 253, 1, 0, 0, 0, 0];
    body.extend(attribute(DESTINATION, &[10, 77, 0, 0]));
    body.extend(attribute(INTERFACE, &loopback.get().to_ne_bytes()));
    body.extend(attribute(FLOW, &7u32.to_ne_bytes()));
    routing(NEW_ROUTE, NEW, &body)?;
    let link = app.install(Hook::Tcx(loopback), "leaving")?;
    let send = || {
        UdpSocket::bind((LOCAL, 0))?.send_to(b"rsl!", (target, 5012))?;
        Ok(())
    };
    inside(|| classed(send))?;
    drop(link);
    app.passed("leaving", 21, 1)
}

/// Programs for the members of a cgroup, and for new cgroups.
fn groups(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let root = File::open("/sys/fs/cgroup")?;
    let hook = Hook::Cgroup(root.as_fd());
    let socket = UdpSocket::bind((LOCAL, 0))?;
    let link = app.install(hook, "owner")?;
    inside(|| {
        // A socket belongs to the cgroup that made it.
        let member = UdpSocket::bind((LOCAL, 5013))?;
        member.send_to(b"rsl!", member.local_addr()?)?;
        Ok(())
    })?;
    drop(link);
    app.passed("owner", 22, 1)?;

    let link = app.install(hook, "multipath")?;
    multipath(6003)?;
    app.noted("multipath", 11, 1, 1)?;
    let _ = TcpStream::connect((LOCAL, 6003));
    drop(link);
    app.noted("multipath, one path", 11, 2, 0)?;

    let link = app.install(hook, "option")?;
    socket.set_broadcast(true)?;
    drop(link);
    app.passed("option", 23, 1)?;

    let path = "/sys/fs/cgroup/raw";
    let link = app.install(Hook::BtfTracePoint("cgroup_mkdir", btf), "group")?;
    fs::create_dir(path)?;
    drop(link);
    fs::remove_dir(path)?;
    app.passed("group", 24, 1)
}

/// Let Linux measure every program that starts, if it can.
fn measures() -> Result<bool> {
    const POLICY: &str = "/sys/kernel/security/ima/policy";
    if !Path::new(POLICY).try_exists()? {
        mount(c"securityfs", c"/sys/kernel/security")?;
    }
    if !Path::new(POLICY).try_exists()? {
        writeln!(
            io::stdout(),
            "not tested without CONFIG_IMA: the results of ima_file_hash and ima_inode_hash"
        )?;
        return Ok(false);
    }
    fs::write(POLICY, "measure func=BPRM_CHECK mask=MAY_EXEC\n")?;
    Ok(true)
}

/// Start this program once with a mark.
fn execute(app: &mut App, btf: &Btf<'_>, measured: bool) -> Result<()> {
    let start = || Command::new(env::current_exe()?).arg(STARTED).output();
    assert!(!start()?.status.success(), "marked without the program");
    let link = app.install(Hook::Lsm("bprm_creds_for_exec", btf), "execute")?;
    let marked = start()?;
    drop(link);
    app.passed("execute", 25, 1)?;
    writeln!(io::stdout(), "files measured: {measured}")?;
    assert!(marked.status.success(), "{marked:?}");
    Ok(())
}

fn acknowledge(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let link = app.object.struct_ops("EAGER", btf)?.attach()?;
    let mut connection = connect("rsl_eager")?;
    window(&mut connection)?;
    drop((connection, link));
    assert!(app.notes.count(28)? > 0, "no acknowledgement");
    always(app, "acknowledge", 28)
}

/// Programs that change packets on a route.
fn routes(app: &mut App) -> Result<()> {
    if !netlink::modules(&["veth"], "changed packets on routes")? {
        return Ok(());
    }
    let here = Ipv4Addr::new(10, 6, 0, 1);
    let network = |last| Ipv6Addr::new(0xfd06, 0, 0, 0, 0, 0, 0, last);
    let pair = netlink::pair("rslraw", here, network(1))?;
    for name in ["wrap", "visit"] {
        let program = app.object.program_mut(name).ok_or("missing program")?;
        program
            .load()
            .map_err(|error| format!("loading {name}: {error}"))?;
    }

    let target = Ipv4Addr::new(10, 78, 0, 1);
    let route = Route::new(target, 32, pair.here).headroom(20);
    let link = route.attach(&[app.program("wrap")?])?;
    let _ = UdpSocket::bind((here, 0))?.send_to(b"rsl!", (target, 9));
    link.detach()?;
    app.passed("wrap", 26, 1)?;

    fs::write("/proc/sys/net/ipv6/conf/all/forwarding", "1")?;
    let segment = Ipv6Addr::new(0xfd0b, 0, 0, 0, 0, 0, 0, 1);
    let link = Route::new(segment, 128, pair.here).attach(&[app.program("visit")?])?;
    inject(pair, 0x86dd, &listed(network(2), segment, network(3)))?;
    link.detach()?;
    app.passed("visit", 27, 1)
}
