//! Attach the programs of the object `attached`, which call functions that
//! Linux offers only at certain hooks, and cause what they wait for.

use std::ffi::CStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::{UnixListener, UnixStream};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::program::Hook;

use super::helpers::{App, member};
use super::network::connection;
use super::packets::{cgroups, enable, synthetic};
use super::resources::call;
use super::structures::wait;
use super::{Result, mount};

const TEST: &str = "bpf_fentry_test1";

pub(super) fn run() -> Result<()> {
    cgroups()?;
    let loopback = enable(c"lo")?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let object = fs::read("/attached.o")?;
    let mut app = App::load(
        "attached",
        &Image::parse(&object)?.bind_for(&Globals::default(), &btf)?,
    )?;
    files(&mut app, &btf)?;
    functions(&mut app, &btf)?;
    ended(&mut app, &btf)?;
    packets(&mut app, loopback)?;
    member(|group| sockets(&mut app, group))
}

fn status(code: i32) -> io::Result<()> {
    if code < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn files(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    fs::create_dir_all("/files")?;
    mount(c"tmpfs", c"/files")?;
    File::create("/files/one")?;
    let link = app.install(Hook::Lsm("inode_getxattr", btf), "labels")?;

    // SAFETY: Both texts end with a zero, and nothing is written.
    let size = unsafe {
        let path = c"/files/one".as_ptr();
        libc::getxattr(path, c"user.none".as_ptr(), std::ptr::null_mut(), 0)
    };
    assert!(size < 0);
    drop(link);
    app.passed("labels", 0, 1)?;

    let link = app.install(Hook::Lsm("file_post_open", btf), "opened")?;
    drop(File::open("/files/one"));
    drop(link);
    app.passed("opened", 1, 1)?;

    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    let (name, value): (&CStr, _) = (c"user.rsl", b"left");

    // SAFETY: The name ends with a zero and the value has four bytes.
    status(unsafe {
        let value = value.as_ptr().cast();
        libc::fsetxattr(socket.as_raw_fd(), name.as_ptr(), value, 4, 0)
    })?;
    let link = app.install(Hook::Lsm("socket_connect", btf), "connecting")?;
    socket.connect(socket.local_addr()?)?;
    drop(link);
    app.passed("connecting", 2, 1)
}

fn functions(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let links = [
        app.install(Hook::Function(TEST, btf), "both")?,
        app.install(Hook::KProbes(&[TEST]), "probes")?,
        app.install(Hook::Function(TEST, btf), "refresh")?,
    ];
    app.program("both")?.run(&mut [])?;
    drop(links);
    app.noted("both", 3, 1, 41)?;
    app.noted("probes", 4, 1, 50)?;
    app.passed("refresh", 7, 1)?;

    let link = app.install(Hook::BtfTracePoint("bpf_trigger_tp", btf), "fired")?;
    call(app, "fires")?;
    drop(link);
    app.noted("fires", 5, 1, 9)?;
    app.noted("fired", 6, 1, 9)
}

/// Let a program end a connection under its two owners. The iterator finds
/// one end first, and Linux tells the other end by a reset.
fn ended(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let (client, server) = connection()?;
    let link = app.install(Hook::Iterator("tcp", btf), "ends")?;
    link.read()?.read_to_end(&mut Vec::new())?;
    drop(link);
    app.noted("ends", 8, 1, 0)?;
    let mut errors = [client, server].map(|mut end| {
        let error = end.read(&mut [0]).err();
        error.and_then(|error| error.raw_os_error())
    });
    errors.sort_unstable();
    assert_eq!(errors, [libc::ECONNABORTED, libc::ECONNRESET].map(Some));
    Ok(())
}

fn packets(app: &mut App, loopback: NonZeroU32) -> Result<()> {
    const COOKIES: &str = "/proc/sys/net/ipv4/tcp_syncookies";
    const OPTIONS: [&str; 3] = [
        "/proc/sys/net/ipv4/tcp_timestamps",
        "/proc/sys/net/ipv4/tcp_window_scaling",
        "/proc/sys/net/ipv4/tcp_sack",
    ];
    let mut frame = synthetic();
    let (_, changed) = app.frame("slices", 9, &frame)?;
    frame[1] = 0xaa;
    assert_eq!(changed, frame);

    // Without cookies, Linux would remember the first packet and not ask.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 6100))?;
    let link = app.install(Hook::Tcx(loopback), "accepts")?;
    fs::write(COOKIES, "2")?;
    for option in OPTIONS {
        fs::write(option, "0")?;
    }
    let mut client = TcpStream::connect(listener.local_addr()?)?;
    let (mut server, _) = listener.accept()?;
    fs::write(COOKIES, "1")?;
    for option in OPTIONS {
        fs::write(option, "1")?;
    }
    drop(link);
    app.noted("accepts", 10, 1, 0)?;
    client.write_all(b"hello")?;
    server.read_exact(&mut [0; 5])?;
    assert_eq!(segment(&server)?, 600);
    Ok(())
}

/// Largest number of bytes that the connection sends in one packet.
fn segment(socket: &TcpStream) -> io::Result<i32> {
    let mut value = 0;
    let mut size = 4;

    // SAFETY: Linux writes at most the four bytes of the value.
    status(unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_MAXSEG,
            (&raw mut value).cast(),
            &raw mut size,
        )
    })?;
    Ok(value)
}

fn sockets(app: &mut App, group: &File) -> Result<()> {
    let group = Hook::Cgroup(group.as_fd());
    let link = app.install(group, "refuses")?;
    let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 6101))?;
    let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    sender.connect(receiver.local_addr()?)?;
    sender.set_nonblocking(true)?;
    sender.send(b"hello")?;
    let error = sender.recv(&mut [0]).err();
    drop(link);
    app.noted("refuses", 11, 1, 0)?;
    let error = error.and_then(|error| error.raw_os_error());
    assert_eq!(error, Some(libc::EHOSTUNREACH));

    let there = UnixListener::bind("/files/there")?;
    let link = app.install(group, "redirects")?;
    let client = UnixStream::connect("/files/nowhere")?;
    drop(link);
    app.noted("redirects", 12, 1, 0)?;
    drop((client, there.accept()?));

    let link = app.install(group, "times")?;
    let (mut client, mut server) = connection()?;
    client.write_all(b"hello")?;
    server.read_exact(&mut [0; 5])?;
    wait("the acknowledgement", || Ok(app.notes.count(14)? > 0))?;
    drop(link);
    app.noted("times", 13, 1, 0)
}
