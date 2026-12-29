//! Attach the programs of the object `attached`, which call functions that
//! Linux offers only at certain hooks, and cause what they wait for.

use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{Array, take};
use rsl_ebpf::program::{Hook, XdpMode};

use super::helpers::{App, member};
use super::network::{NEW, ask, attribute, connection, create, enable_pair, send};
use super::packets::{cgroups, enable, synthetic};
use super::resources::call;
use super::structures::wait;
use super::verity::protect;
use super::{Result, group_id, mount, part, present};

const TEST: &str = "bpf_fentry_test1";

/// Whether new devices go without IPv6.
const QUIET: &str = "/proc/sys/net/ipv6/conf/default/disable_ipv6";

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
    part("attached: files", || files(&mut app, &btf))?;
    part("attached: functions", || functions(&mut app, &btf))?;
    part("attached: ended", || ended(&mut app, &btf))?;
    part("attached: packets", || packets(&mut app, loopback))?;
    part("attached: member", || {
        member(|group| sockets(&mut app, group))
    })?;
    part("attached: cards", || cards(&mut app))?;
    part("attached: protection", || protection(&mut app, loopback))
}

fn status(code: i32) -> io::Result<()> {
    if code < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A program reads the digest that the kernel has for a protected file.
fn digest(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    /// `ENODATA`: the file has no protection.
    const NOTHING: u64 = 61;
    let Some(expected) = protect()? else {
        writeln!(io::stdout(), "not tested without loop: fs-verity")?;
        return Ok(());
    };
    let digests: Array<[u32; 10]> = take(&mut app.object, "DIGEST")?;
    let link = app.install(Hook::Lsm("file_post_open", btf), "measured")?;
    drop(File::open("/files/one"));
    app.noted("measured", 19, 1, NOTHING)?;
    drop(File::open("/protected/file")?);
    drop(link);
    app.noted("measured", 19, 2, 0)?;
    let digest = digests.get(0)?;
    let digest: Vec<u8> = digest.into_iter().flat_map(u32::to_ne_bytes).collect();
    assert_eq!(digest[..36], expected);
    assert_eq!(digest[36..], [0; 4]);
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
    digest(app, btf)?;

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
    // A cgroup without tasks has no numbers of its own.
    let empty = Path::new("/sys/fs/cgroup/empty");
    fs::create_dir(empty)?;
    let stale: Array<u64> = take(&mut app.object, "STALE")?;
    stale.set(0, &group_id(&File::open(empty)?)?)?;
    let links = [
        app.install(Hook::Function("bpf_rstat_flush", btf), "collects")?,
        app.install(Hook::Function(TEST, btf), "both")?,
        app.install(Hook::KProbes(&[TEST]), "probes")?,
        app.install(Hook::Function(TEST, btf), "refresh")?,
    ];
    app.program("both")?.run(&mut [])?;
    drop(links);
    app.noted("both", 3, 1, 41)?;
    app.noted("probes", 4, 1, 50)?;
    app.passed("refresh", 7, 1)?;
    app.noted("collects", 20, 1, 1)?;
    fs::remove_dir(empty)?;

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
    for end in [&client, &server] {
        end.set_read_timeout(Some(Duration::from_secs(5)))?;
    }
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
    let settings = [COOKIES].into_iter().chain(OPTIONS);
    let before = settings
        .map(|name| Ok((name, fs::read(name)?)))
        .collect::<io::Result<Vec<_>>>()?;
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
    for (name, value) in before {
        fs::write(name, value)?;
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
    sender.set_read_timeout(Some(Duration::from_secs(5)))?;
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

/// Programs that receive packets from a device.
fn cards(app: &mut App) -> Result<()> {
    let program = app.object.program_mut("pulls").ok_or("missing program")?;
    program.load()?;

    // The start of a `struct xdp_md` whose first part ends at 3000.
    let mut context = [0; 24];
    context[4..8].copy_from_slice(&3000u32.to_ne_bytes());
    let frame = vec![5; 5000];
    let test = program.fd()?.test().frame(&frame);
    test.context(&mut context).run(&mut [])?;
    app.passed("pulls", 16, 1)?;

    if !present("veth")? {
        writeln!(io::stdout(), "not tested without veth: hints of a device")?;
        return Ok(());
    }

    // No announcements beside the packet of this test.
    let before = fs::read(QUIET)?;
    fs::write(QUIET, "1")?;
    create("veth", c"rslhint").map_err(|error| format!("creating veth: {error}"))?;
    fs::write(QUIET, before)?;
    let [here, there] = enable_pair([c"rslhint", &peer(c"rslhint")?])?;
    let links = [
        app.install(Hook::Tcx(there), "tags")?,
        app.install(Hook::Xdp(here, XdpMode::DriverBound), "described")?,
    ];
    send(there)?;
    wait("the packet", || Ok(app.notes.count(15)? > 0))?;
    drop(links);
    app.passed("described", 15, 1)
}

/// Name of the device at the other end of a pair. Linux chose it, and other
/// tests leave devices behind.
fn peer(name: &CStr) -> Result<CString> {
    let number = fs::read_to_string(format!("/sys/class/net/{}/iflink", name.to_str()?))?;
    let mut buffer = [0u8; libc::IFNAMSIZ];

    // SAFETY: The buffer has the size that Linux asks for.
    let found = unsafe { libc::if_indextoname(number.trim().parse()?, buffer.as_mut_ptr().cast()) };
    if found.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    Ok(CStr::from_bytes_until_nul(&buffer)?.to_owned())
}

/// Receive a packet through `IPsec`, with a cipher that changes nothing.
fn protection(app: &mut App, loopback: NonZeroU32) -> Result<()> {
    if !present("esp4")? {
        writeln!(io::stdout(), "not tested without esp4: IPsec")?;
        return Ok(());
    }
    ask(libc::NETLINK_XFRM, 0x10, NEW, &security())
        .map_err(|error| format!("adding the protection: {error}"))?;
    app.frame("protections", 17, &synthetic())?;

    // The index of the protection and a sequence number, a whole packet, and
    // at the end how many bytes fill it up and the kind of the packet.
    let mut packet = 0x1234u32.to_be_bytes().to_vec();
    packet.extend(1u32.to_be_bytes());
    let mut inner = synthetic()[14..].to_vec();
    inner[22..24].copy_from_slice(&6102u16.to_be_bytes());
    let sum = checksum(&inner[..20]);
    inner[10..12].copy_from_slice(&sum.to_be_bytes());
    assert_eq!(inner.len() % 4, 2);
    packet.extend(inner);
    packet.extend([0, 4]);

    let link = app.install(Hook::Tcx(loopback), "protected")?;

    // SAFETY: The address and the packet are live, and their sizes match.
    let sent = unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_RAW, libc::IPPROTO_ESP);
        status(fd)?;
        let socket = OwnedFd::from_raw_fd(fd);
        let mut address: libc::sockaddr_in = std::mem::zeroed();
        address.sin_family = libc::sa_family_t::try_from(libc::AF_INET)?;
        address.sin_addr.s_addr = u32::from_ne_bytes([127, 0, 0, 1]);
        libc::sendto(
            socket.as_raw_fd(),
            packet.as_ptr().cast(),
            packet.len(),
            0,
            (&raw const address).cast(),
            libc::socklen_t::try_from(size_of_val(&address))?,
        )
    };
    status(i32::try_from(sent)?)?;
    wait("the protected packet", || Ok(app.notes.count(18)? > 0))?;
    drop(link);
    app.passed("protected", 18, 1)
}

/// Sum of an IPv4 header whose own sum is zero.
pub(super) fn checksum(header: &[u8]) -> u16 {
    let words = header.chunks_exact(2);
    let sum: u32 = words
        .map(|word| u32::from(u16::from_be_bytes([word[0], word[1]])))
        .sum();
    let folded = (sum & 0xffff) + (sum >> 16);
    !u16::try_from(folded).expect("a short header")
}

/// A `struct xfrm_usersa_info`: packets to this host, inside of others, with
/// the index 0x1234 and the request 7. It never expires. The cipher follows.
fn security() -> Vec<u8> {
    const LOCAL: [u8; 16] = [127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    const CIPHER: u16 = 2;
    const TUNNEL: u8 = 1;

    // Any traffic may use it. Then what it is for and who sends.
    let mut body = vec![0; 56];
    body.extend(LOCAL);
    body.extend(0x1234u32.to_be_bytes());
    body.extend([50, 0, 0, 0]);
    body.extend(LOCAL);

    // Limits in bytes and packets, times, use so far and failures.
    body.extend([0xff; 32]);
    body.extend([0; 32 + 32 + 12]);
    body.extend(0u32.to_ne_bytes());
    body.extend(7u32.to_ne_bytes());
    body.extend(2u16.to_ne_bytes());
    body.extend([TUNNEL, 0, 0]);
    body.resize(224, 0);

    let mut cipher = b"ecb(cipher_null)".to_vec();
    cipher.resize(68, 0);
    body.extend(attribute(CIPHER, &cipher));
    body
}
