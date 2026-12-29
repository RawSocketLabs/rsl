//! Attach every kind of cgroup program to one cgroup and check from inside
//! it what each changes. Clients know port 4000 and servers use port 4001.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::time::Duration;

use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::Object;
use rsl_ebpf::program::{Anchor, AttachOptions, Hook, Position, ProgramError};

use super::functions::Notes;
use super::packets::{cgroups, enable};
use super::{Result, part};

const FRONT: u16 = 4000;
const BACK: u16 = 4001;
const ASKED: u64 = 4000;
const REAL: u64 = 4001;

/// Added to the error number of a failed call.
const FAILED: u64 = 1000;

/// Reduce a call to one number.
fn outcome(result: io::Result<u64>) -> Result<u64> {
    match result {
        Ok(value) => Ok(value),
        Err(error) => {
            let code = error.raw_os_error().ok_or(error)?;
            Ok(FAILED + u64::try_from(code)?)
        }
    }
}

const fn refused(code: i32) -> u64 {
    FAILED + code.unsigned_abs() as u64
}

fn local(v6: bool, port: u16) -> SocketAddr {
    if v6 {
        (Ipv6Addr::LOCALHOST, port).into()
    } else {
        (Ipv4Addr::LOCALHOST, port).into()
    }
}

fn option(socket: &impl AsRawFd, level: i32, name: i32) -> io::Result<u64> {
    let mut value = 0u32;
    let mut size: libc::socklen_t = 4;

    // SAFETY: Both pointers are writable and the size matches the value.
    let status = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            level,
            name,
            (&raw mut value).cast(),
            &raw mut size,
        )
    };
    if status == 0 {
        Ok(u64::from(value))
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Mark that a new socket has.
fn mark() -> io::Result<u64> {
    let socket = UdpSocket::bind(local(false, 0))?;
    option(&socket, libc::SOL_SOCKET, libc::SO_MARK)
}

fn close() -> io::Result<u64> {
    UdpSocket::bind(local(false, 0)).map(|_| 0)
}

/// Port that a socket gets after asking for `port`.
fn bound(v6: bool, port: u16) -> io::Result<u64> {
    let socket = UdpSocket::bind(local(v6, port))?;
    Ok(socket.local_addr()?.port().into())
}

/// Connect to an address that exists only as a translation.
fn connect(v6: bool) -> io::Result<u64> {
    let server = UdpSocket::bind(local(v6, BACK))?;
    let client = UdpSocket::bind(local(v6, 0))?;
    let server_name: SocketAddr = if v6 {
        (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), FRONT).into()
    } else {
        (Ipv4Addr::new(192, 0, 2, 1), FRONT).into()
    };
    client.connect(server_name)?;
    let connected = client.peer_addr()? == server.local_addr()?;
    Ok(connected.into())
}

/// Send to the front. Only a translated datagram arrives.
fn send(v6: bool) -> io::Result<u64> {
    let server = UdpSocket::bind(local(v6, BACK))?;
    server.set_read_timeout(Some(Duration::from_millis(20)))?;
    UdpSocket::bind(local(v6, 0))?.send_to(b"x", local(v6, FRONT))?;
    server.recv(&mut [0]).map(|bytes| bytes as u64)
}

/// Port from which a datagram seems to come.
fn receive(v6: bool) -> io::Result<u64> {
    let server = UdpSocket::bind(local(v6, BACK))?;
    let client = UdpSocket::bind(local(v6, 0))?;
    server.send_to(b"x", client.local_addr()?)?;
    Ok(client.recv_from(&mut [0])?.1.port().into())
}

fn peer(v6: bool) -> io::Result<u64> {
    let _server = UdpSocket::bind(local(v6, BACK))?;
    let client = UdpSocket::bind(local(v6, 0))?;
    client.connect(local(v6, BACK))?;
    Ok(client.peer_addr()?.port().into())
}

/// Use every address call of Unix sockets once.
fn unix() -> io::Result<u64> {
    let (here, there) = (Path::new("/tmp/here"), Path::new("/tmp/there"));
    let client = UnixDatagram::bind(here)?;
    let server = UnixDatagram::bind(there)?;
    client.send_to(b"x", there)?;
    client.connect(there)?;
    let (_, sender) = server.recv_from(&mut [0])?;
    let same = sender.as_pathname() == Some(here)
        && client.peer_addr()?.as_pathname() == Some(there)
        && client.local_addr()?.as_pathname() == Some(here);
    fs::remove_file(here)?;
    fs::remove_file(there)?;
    Ok(same.into())
}

fn keepalive() -> io::Result<u64> {
    let socket = UdpSocket::bind(local(false, 0))?;
    option(&socket, libc::SOL_SOCKET, libc::SO_KEEPALIVE)
}

fn time_to_live() -> io::Result<u64> {
    let socket = UdpSocket::bind(local(false, 0))?;
    socket.set_ttl(33)?;
    socket.ttl().map(Into::into)
}

fn domain_name() -> io::Result<u64> {
    fs::read_to_string("/proc/sys/kernel/domainname")?;
    fs::write("/proc/sys/kernel/domainname", "rsl").map(|()| 0)
}

fn null_device() -> io::Result<u64> {
    File::open("/dev/null")?;
    File::options().write(true).open("/dev/null").map(|_| 0)
}

/// Did both sides agree on congestion notification?
fn notification() -> io::Result<u64> {
    const NEGOTIATED: u8 = 8;
    let listener = TcpListener::bind(local(false, 0))?;
    let client = TcpStream::connect(listener.local_addr()?)?;
    let (mut server, _) = listener.accept()?;

    // The reply proves that the server also saw the end of the handshake.
    (&client).write_all(b"x")?;
    server.read_exact(&mut [0])?;

    // SAFETY: All zero is a valid tcp_info. The call gets its exact size.
    let (status, info) = unsafe {
        let mut info: libc::tcp_info = std::mem::zeroed();
        let mut size = libc::socklen_t::try_from(size_of_val(&info)).expect("small");
        let status = libc::getsockopt(
            client.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_INFO,
            (&raw mut info).cast(),
            &raw mut size,
        );
        (status, info)
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((info.tcpi_options & NEGOTIATED != 0).into())
}

/// One program, what it notes for one trigger, and what the trigger sees
/// with and without it.
type Case = (
    &'static str,
    u32,
    (u64, u64),
    fn() -> io::Result<u64>,
    u64,
    u64,
);

const CASES: &[Case] = &[
    ("create", 0, (1, 17), mark, 7, 0),
    ("release", 1, (1, 17), close, 0, 0),
    (
        "after_bind4",
        2,
        (1, REAL),
        || bound(false, BACK),
        refused(libc::EPERM),
        REAL,
    ),
    (
        "after_bind6",
        3,
        (1, REAL),
        || bound(true, BACK),
        refused(libc::EPERM),
        REAL,
    ),
    ("bind4", 4, (1, ASKED), || bound(false, FRONT), REAL, ASKED),
    ("bind6", 5, (1, ASKED), || bound(true, FRONT), REAL, ASKED),
    (
        "connect4",
        6,
        (1, ASKED),
        || connect(false),
        1,
        refused(libc::ENETUNREACH),
    ),
    (
        "connect6",
        7,
        (1, ASKED),
        || connect(true),
        1,
        refused(libc::ENETUNREACH),
    ),
    ("connect_unix", 8, (1, 0), unix, 1, 1),
    ("sendmsg_unix", 9, (1, 0), unix, 1, 1),
    ("recvmsg_unix", 10, (1, 0), unix, 1, 1),
    ("getpeername_unix", 11, (1, 0), unix, 1, 1),
    ("getsockname_unix", 12, (1, 0), unix, 1, 1),
    (
        "sendmsg4",
        13,
        (1, ASKED),
        || send(false),
        1,
        refused(libc::EAGAIN),
    ),
    (
        "sendmsg6",
        14,
        (1, ASKED),
        || send(true),
        1,
        refused(libc::EAGAIN),
    ),
    ("recvmsg4", 15, (1, REAL), || receive(false), ASKED, REAL),
    ("recvmsg6", 16, (1, REAL), || receive(true), ASKED, REAL),
    ("getpeername4", 17, (1, REAL), || peer(false), ASKED, REAL),
    ("getpeername6", 18, (1, REAL), || peer(true), ASKED, REAL),
    (
        "getsockname4",
        19,
        (1, REAL),
        || bound(false, BACK),
        ASKED,
        REAL,
    ),
    (
        "getsockname6",
        20,
        (1, REAL),
        || bound(true, BACK),
        ASKED,
        REAL,
    ),
    ("getsockopt", 21, (1, 4), keepalive, 1, 0),
    ("setsockopt", 22, (1, 33), time_to_live, 42, 33),
    ("sysctl", 23, (1, 0), domain_name, refused(libc::EPERM), 0),
    (
        "device",
        24,
        (1, 0x103),
        null_device,
        refused(libc::EPERM),
        0,
    ),
    ("connection", 25, (2, 5), notification, 1, 0),
];

pub(super) fn run() -> Result<()> {
    enable(c"lo")?;
    cgroups()?;
    let path = Path::new("/sys/fs/cgroup/decided");
    fs::create_dir(path)?;
    fs::write(path.join("cgroup.procs"), b"0")?;
    let group = File::open(path)?;
    let bytes = fs::read("/groups.o")?;
    let mut app = Image::parse(&bytes)?.bind(&Globals::default())?.load()?;
    let notes = Notes::take(&mut app)?;
    let hook = Hook::Cgroup(group.as_fd());

    for &(name, slot, noted, trigger, with, without) in CASES {
        let link = hook
            .install(&mut app, name)
            .map_err(|error| format!("installing {name}: {error}"))?;
        let seen = outcome(trigger())?;
        let left = (notes.count(slot)?, notes.value(slot).unwrap_or(u64::MAX));
        drop(link);
        let after = outcome(trigger())?;
        if (seen, left, after) != (with, noted, without) {
            return Err(format!(
                "{name}: saw {seen} and noted {left:?}, then saw {after}. \
                 Expected {with}, {noted:?} and {without}"
            )
            .into());
        }
        assert_eq!(notes.count(slot)?, noted.0, "{name} after detach");
        writeln!(io::stdout(), "{name} with={with} without={without}")?;
    }
    part("groups: order", || order(&mut app, &notes, hook))?;

    fs::write("/sys/fs/cgroup/cgroup.procs", b"0")?;
    fs::remove_dir(path)?;
    Ok(())
}

/// Two programs in one chain, a program that takes the place of another,
/// and a link that ends early.
fn order(app: &mut Object, notes: &Notes, hook: Hook<'_>) -> Result<()> {
    let last = || -> Result<u64> {
        close()?;
        notes.value(26)
    };
    for name in ["first", "second"] {
        app.program_mut(name).ok_or("missing program")?.load()?;
    }
    let first = app.program("first").ok_or("missing first")?;
    let second = app.program("second").ok_or("missing second")?;
    let link = hook.attach(first)?;
    let ends_with = |options: AttachOptions<'_>| -> Result<u64> {
        let _link = hook
            .attach_with(second, &options)
            .map_err(|error| format!("{options:?}: {error}"))?;
        last()
    };
    for (position, expected) in [
        (Position::Last, 2),
        (Position::First, 1),
        (Position::Before(Anchor::Link(&link)), 1),
        (Position::After(Anchor::Link(&link)), 2),
    ] {
        let options = AttachOptions::new().position(position);
        assert_eq!(ends_with(options)?, expected, "{position:?}");
    }
    assert_eq!(ends_with(AttachOptions::new().preorder())?, 1);

    // Linux looks here only among the programs that have no link.
    let program = Position::Before(Anchor::Program(first.fd()?));
    let options = AttachOptions::new().position(program);
    assert!(matches!(
        hook.attach_with(second, &options),
        Err(ProgramError::Choice(_))
    ));

    // Nobody changed the chain so often.
    let stale = AttachOptions::new().revision(1_000_000);
    assert!(hook.attach_with(second, &stale).is_err());

    // Only from the program that is there.
    let [one, two] = [first, second].map(|program| program.fd());
    let (one, two) = (one?, two?);
    link.update_from(one, second)?;
    assert_eq!(last()?, 2);
    let Err(ProgramError::Io(error)) = link.update_from(one, first) else {
        return Err("an update from a program that is gone".into());
    };
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(last()?, 2);
    link.update_from(two, first)?;
    link.update(second)?;
    assert_eq!(last()?, 2);
    link.update(first)?;
    assert_eq!(last()?, 1);
    let before = notes.count(26)?;
    link.detach()?;
    last()?;
    assert_eq!(notes.count(26)?, before);
    assert!(link.update(second).is_err());
    writeln!(io::stdout(), "cgroup chain order, update and detach")?;
    Ok(())
}
