//! Run the programs of the object `helpers`, which call every safe helper
//! function, and check from outside what the helpers changed.

use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Image, Prepared};
use rsl_ebpf::loader::Object;
use rsl_ebpf::program::{Counter, Hook, Link, ProgramFd, Sampling};

use super::functions::Notes;
use super::network::{connection, create, enable_pair, insert, socket_map};
use super::packets::{cgroups, enable, request, synthetic};
use super::{Result, group_id, part, present};

const TEST: &str = "bpf_fentry_test2";
const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;

/// An application whose programs check themselves.
pub(super) struct App {
    /// Name of the object and of its source file.
    source: &'static str,
    pub(super) object: Object,
    pub(super) notes: Notes,
}

impl App {
    pub(super) fn open(source: &'static str) -> Result<Self> {
        let bytes = fs::read(format!("/{source}.o"))?;
        let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
        let kernel = Btf::parse(&kernel)?;
        let plan = Image::parse(&bytes)?.bind_for(&Globals::default(), &kernel)?;
        Self::load(source, &plan)
    }

    pub(super) fn load(source: &'static str, plan: &Prepared<'_>) -> Result<Self> {
        let mut object = plan.load()?;
        let notes = Notes::take(&mut object)?;
        Ok(Self {
            source,
            object,
            notes,
        })
    }

    /// A program that was loaded before.
    pub(super) fn program(&self, name: &str) -> Result<&ProgramFd> {
        Ok(self.object.program(name).ok_or("missing program")?.fd()?)
    }

    /// Require that a program ran `calls` times in all and that every check
    /// of its last run passed.
    pub(super) fn passed(&self, name: &str, slot: u32, calls: u64) -> Result<()> {
        let count = self.notes.count(slot)?;
        if count != calls {
            return Err(format!("{name} ran {count} times, not {calls}").into());
        }
        self.clean(name, slot)
    }

    /// Check the number of calls and the last value, for a program that notes
    /// something else than the result of its checks.
    pub(super) fn noted(&self, name: &str, slot: u32, calls: u64, value: u64) -> Result<()> {
        let seen = (self.notes.count(slot)?, self.notes.value(slot)?);
        if seen != (calls, value) {
            return Err(format!("{name}: {seen:?}, expected {calls} and {value}").into());
        }
        writeln!(io::stdout(), "{name} noted {value}")?;
        Ok(())
    }

    pub(super) fn clean(&self, name: &str, slot: u32) -> Result<()> {
        let value = self.notes.value(slot)?;
        if value != 0 {
            let error = i32::from_ne_bytes(u32::try_from(value >> 32)?.to_ne_bytes());
            let line = value & 0xffff_ffff;
            let source = self.source;
            return Err(
                format!("{name} failed at {source}.rs:{line}, helper result {error}").into(),
            );
        }
        writeln!(io::stdout(), "{name} passed")?;
        Ok(())
    }

    /// Run a packet program on a frame. Returns the result and the frame.
    pub(super) fn frame(&mut self, name: &str, slot: u32, frame: &[u8]) -> Result<(u32, Vec<u8>)> {
        let program = self.object.program_mut(name).ok_or("missing program")?;
        program
            .load()
            .map_err(|error| format!("loading {name}: {error}"))?;
        let calls = self.notes.count(slot)?;
        let mut output = [0; 256];
        let run = program
            .fd()?
            .test_run(frame, &mut output)
            .map_err(|error| format!("running {name}: {error}"))?;
        let (code, data) = (run.return_value, run.data.to_vec());
        self.passed(name, slot, calls + 1)?;
        Ok((code, data))
    }

    /// Run a packet program again, as if a device had computed the sum of the
    /// whole packet. Linux fails if that sum is wrong afterwards.
    fn summed(&self, name: &str, frame: &[u8]) -> Result<()> {
        self.program(name)?
            .test()
            .frame(frame)
            .checksum()
            .run(&mut [])
            .map_err(|error| format!("sum of the packet after {name}: {error}"))?;
        Ok(())
    }

    pub(super) fn install(&mut self, hook: Hook<'_>, name: &str) -> Result<Link> {
        hook.install(&mut self.object, name)
            .map_err(|error| format!("installing {name}: {error}").into())
    }
}

pub(super) fn run() -> Result<()> {
    let loopback = enable(c"lo")?;
    cgroups()?;

    // Without this, a route lookup fails before it looks at any route.
    fs::write("/proc/sys/net/ipv4/ip_forward", "1")?;
    fs::write("/proc/sys/net/ipv6/conf/all/forwarding", "1")?;
    let mut app = App::open("helpers")?;
    part("helpers: direct", || {
        let done = direct(&mut app);

        // SAFETY: This takes plain numbers. This process has one thread.
        assert_eq!(unsafe { libc::setregid(0, libc::gid_t::MAX) }, 0);
        done
    })?;
    part("helpers: signals", || signals(&mut app))?;
    part("helpers: tracing", || tracing(&mut app))?;
    part("helpers: sockets", || sockets(&mut app, loopback))?;
    part("helpers: frames", || frames(&mut app))?;
    part("helpers: messages", || messages(&mut app))?;
    part("helpers: groups", || groups(&mut app))?;
    part("helpers: options", || options(&mut app))?;
    part("helpers: routes", || routes(&mut app, loopback))
}

fn direct(app: &mut App) -> Result<()> {
    let mut word = 41u64;
    let text = c"-12";

    // SAFETY: Both calls take plain numbers. This process has one thread.
    let (thread, status) = unsafe {
        (
            u64::try_from(libc::syscall(libc::SYS_gettid))?,
            libc::setregid(7, libc::gid_t::MAX),
        )
    };
    assert_eq!(status, 0);
    let input = [
        u64::from(std::process::id()) << 32 | thread,
        7,
        group_id(&File::open("/sys/fs/cgroup")?)?,
        (&raw mut word).expose_provenance() as u64,
        text.as_ptr().expose_provenance() as u64,
    ];
    let mut input = input.map(u64::to_ne_bytes).concat();

    // The driver of this machine's clock may not be loaded.
    if SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() < 1_000_000_000 {
        // SAFETY: All zero is a valid time, and the call only reads it.
        let status = unsafe {
            let mut time: libc::timespec = std::mem::zeroed();
            time.tv_sec = 1_800_000_000;
            libc::clock_settime(libc::CLOCK_REALTIME, &raw const time)
        };
        assert_eq!(status, 0);
    }

    // Linux enables this a moment after it loads a program that prints. Do it
    // now, so that the first line cannot be lost.
    fs::write(
        "/sys/kernel/tracing/events/bpf_trace/bpf_trace_printk/enable",
        "1",
    )?;
    for (name, slot) in [("loops", 0), ("facts", 1)] {
        let program = app.object.program_mut(name).ok_or("missing program")?;
        program
            .load()
            .map_err(|error| format!("loading {name}: {error}"))?;
        program.fd()?.run(&mut input)?;
        app.passed(name, slot, 1)?;
    }

    // SAFETY: The word is live, and the kernel changed it.
    assert_eq!(unsafe { (&raw const word).read_volatile() }, 42);
    logged(&["rsl -12 has -7 of 1099511627776%", "rsl plain"])
}

/// Find lines in the kernel's trace log.
fn logged(lines: &[&str]) -> Result<()> {
    let log = fs::read_to_string("/sys/kernel/tracing/trace")?;
    for line in lines {
        if !log.contains(line) {
            return Err(format!("{line:?} is missing in {log}").into());
        }
    }
    writeln!(io::stdout(), "the trace log has {lines:?}")?;
    Ok(())
}

fn signals(app: &mut App) -> Result<()> {
    let hook = Hook::TracePoint {
        category: "syscalls",
        event: "sys_enter_getpid",
    };
    let link = app.install(hook, "signals")?;

    // SAFETY: getpid has no arguments. The process has one thread, so its
    // child can go on normally, and it only makes direct system calls.
    let status = unsafe {
        libc::syscall(libc::SYS_getpid);
        app.passed("signals to the first process", 2, 1)?;
        let child = libc::fork();
        if child == 0 {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigaddset(&raw mut set, libc::SIGUSR1);
            libc::sigaddset(&raw mut set, libc::SIGUSR2);
            libc::sigprocmask(libc::SIG_BLOCK, &raw const set, std::ptr::null_mut());
            libc::syscall(libc::SYS_getpid);
            let wait = libc::timespec {
                tv_sec: 1,
                tv_nsec: 0,
            };
            let next = || libc::sigtimedwait(&raw const set, std::ptr::null_mut(), &raw const wait);

            // Linux delivers one for the thread before one for the process.
            let mut found = [next(), next()];
            found.sort_unstable();
            let mut both = [libc::SIGUSR1, libc::SIGUSR2];
            both.sort_unstable();
            libc::_exit((found != both).into());
        }
        let mut status = -1;
        assert_eq!(libc::waitpid(child, &raw mut status, 0), child);
        status
    };
    drop(link);
    app.passed("signals to a child", 2, 2)?;
    assert_eq!(status, 0, "the child missed a signal");
    Ok(())
}

fn tracing(app: &mut App) -> Result<()> {
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let link = app.install(Hook::Iterator("task", &btf), "tasks")?;
    let mut text = Vec::new();
    link.read()?.read_to_end(&mut text)?;
    drop(link);
    app.clean("tasks", 3)?;
    let expected = b"init=5 raw\n";
    assert!(text.windows(expected.len()).any(|part| part == expected));

    // Running one of them makes the kernel call its test functions.
    let hook = Hook::Function(TEST, &btf);
    let links = [
        app.install(hook, "arguments")?,
        app.install(hook, "result")?,
        app.install(Hook::KProbe("bpf_fentry_test3"), "address")?,
    ];
    let program = app.object.program("arguments").ok_or("missing arguments")?;
    program.fd()?.run(&mut [])?;
    drop(links);
    for (name, slot) in [("arguments", 4), ("result", 5), ("address", 6)] {
        app.passed(name, slot, 1)?;
    }
    logged(&["rsl probe at bpf_fentry_test3"])?;

    let sampling = Sampling::period(Counter::TaskClock, 1_000_000)?;
    let link = app.install(Hook::PerfEvent(sampling), "sample")?;
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_millis(100) {
        std::hint::spin_loop();
    }
    drop(link);
    app.clean("sample", 7)
}

/// Sum of 16-bit words as in RFC 1071. Zero for data with a right checksum.
fn sum(parts: &[&[u8]]) -> u16 {
    let mut sum = 0u32;
    for part in parts {
        for word in part.chunks(2) {
            sum += u32::from(word[0]) << 8 | u32::from(*word.get(1).unwrap_or(&0));
        }
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !u16::try_from(sum).expect("folded")
}

/// Checksums of the IPv4 header and of the UDP datagram in a frame.
fn sums(frame: &[u8]) -> (u16, u16) {
    let length = u16::try_from(frame.len() - 34)
        .expect("short")
        .to_be_bytes();
    let udp = sum(&[&frame[26..34], &[0, 17], &length, &frame[34..]]);
    (sum(&[&frame[14..34]]), udp)
}

/// The same for a TCP segment in an IPv6 packet.
fn sum6(frame: &[u8]) -> u16 {
    let length = u16::try_from(frame.len() - 54)
        .expect("short")
        .to_be_bytes();
    sum(&[&frame[22..54], &length, &[0, 6], &frame[54..]])
}

fn frames(app: &mut App) -> Result<()> {
    let mut frame = synthetic();
    let (ip, udp) = sums(&frame);
    frame[24..26].copy_from_slice(&ip.to_be_bytes());
    frame[40..42].copy_from_slice(&udp.to_be_bytes());
    assert_eq!(sums(&frame), (0, 0));

    let sent = || -> Result<u64> {
        let packets = fs::read_to_string("/sys/class/net/lo/statistics/tx_packets")?;
        Ok(packets.trim().parse()?)
    };
    let before = sent()?;
    app.frame("packet", 8, &frame)?;
    assert_eq!(sent()?, before + 1, "one clone leaves");
    app.summed("packet", &frame)?;
    app.frame("shape", 9, &frame)?;

    let (_, changed) = app.frame("translate", 10, &frame)?;
    assert_eq!(changed[26..30], [10, 1, 2, 3]);
    assert_eq!(changed[36..38], [0, 53]);
    assert_eq!(changed[22], 9);
    assert_eq!(sums(&changed), (0, 0), "{changed:?}");
    app.summed("translate", &frame)?;

    let mut frame6 = [0; 80];
    frame6[12..22].copy_from_slice(&[0x86, 0xdd, 0x60, 0, 0, 0, 0, 26, 6, 64]);
    frame6[22..38].copy_from_slice(&Ipv6Addr::LOCALHOST.octets());
    frame6[38..54].copy_from_slice(&Ipv6Addr::LOCALHOST.octets());
    frame6[54..70].copy_from_slice(&[1, 2, 3, 4, 9, 8, 7, 6, 0, 0, 0, 0, 0x50, 0x10, 1, 0]);
    let checksum = sum6(&frame6);
    frame6[70..72].copy_from_slice(&checksum.to_be_bytes());
    assert_eq!(sum6(&frame6), 0);
    let (_, changed) = app.frame("translate6", 11, &frame6)?;
    assert_eq!(changed[22..26], [0x20, 1, 0x0d, 0xb8]);
    assert_eq!(changed[58..62], [1, 2, 3, 4]);
    assert_eq!(changed[38..40], [0x20, 2]);
    assert_eq!(changed[50..54], [5, 6, 7, 8]);
    assert_eq!(sum6(&changed), 0, "{changed:?}");
    app.summed("translate6", &frame6)?;

    // TC_ACT_REDIRECT and XDP_REDIRECT.
    for (name, slot) in [
        ("redirect", 14),
        ("redirect_peer", 15),
        ("redirect_neighbor", 16),
        ("redirect_route", 17),
    ] {
        assert_eq!(app.frame(name, slot, &frame)?.0, 7, "{name}");
    }
    let _udp = UdpSocket::bind((LOCAL, 5001))?;
    assert_eq!(app.frame("frame", 21, &frame)?.0, 4);
    Ok(())
}

fn sockets(app: &mut App, loopback: NonZeroU32) -> Result<()> {
    let server = SocketAddr::from((LOCAL, 5001));
    let udp = UdpSocket::bind(server)?;
    let _udp6 = UdpSocket::bind((Ipv6Addr::LOCALHOST, 5001))?;
    udp.set_read_timeout(Some(Duration::from_millis(100)))?;
    {
        let listener = TcpListener::bind(server)?;
        let mut client = TcpStream::connect(server)?;
        let (mut accepted, _) = listener.accept()?;
        client.write_all(b"hello")?;
        accepted.read_exact(&mut [0; 5])?;
        let mut frame = synthetic();
        frame[34..36].copy_from_slice(&client.local_addr()?.port().to_be_bytes());
        app.frame("sockets", 12, &frame)?;
    }

    let link = app.install(Hook::Tcx(loopback), "sender")?;
    let sender = UdpSocket::bind((LOCAL, 0))?;
    sender.send_to(b"rsl!", server)?;
    udp.recv(&mut [0; 8])?;
    drop(link);
    app.passed("sender", 20, 1)?;

    // The program gives the socket a datagram for another port.
    let stolen = |expected: bool| -> Result<()> {
        sender.send_to(b"rsl!", (LOCAL, 5002))?;
        assert_eq!(udp.recv(&mut [0; 8]).is_ok(), expected);
        Ok(())
    };
    let link = app.install(Hook::Tcx(loopback), "steal")?;
    stolen(true)?;
    drop(link);
    app.passed("steal", 19, 1)?;

    // Take the error that Linux reports for a port without a socket.
    stolen(false)?;
    Ok(())
}

fn messages(app: &mut App) -> Result<()> {
    let map = socket_map()?;
    let _link = app.install(Hook::SocketMap(map.as_fd()), "message")?;
    let (mut client, mut server) = connection()?;
    insert(&map, &client)?;
    let mut received = [0; 8];

    client.write_all(b"hello")?;
    let bytes = server.read(&mut received)?;
    app.passed("message, edited", 22, 1)?;
    assert_eq!(&received[..bytes], b">>ello");

    client.write_all(b"c")?;
    assert!(server.read(&mut received).is_err(), "held back");
    client.write_all(b"at")?;
    server.read_exact(&mut received[..3])?;
    assert_eq!(&received[..3], b"cat");
    app.passed("message, corked", 22, 3)?;

    // Another connection, because a socket keeps the number from `cork`.
    let (mut client, mut server) = connection()?;
    insert(&map, &client)?;
    client.write_all(b"abcdef")?;
    server.read_exact(&mut received[..6])?;
    assert_eq!(&received[..6], b"abcdef");
    app.passed("message, judged in three parts", 22, 6)
}

/// Enter a new cgroup for the time of a test.
pub(super) fn member(test: impl FnOnce(&File) -> Result<()>) -> Result<()> {
    let path = Path::new("/sys/fs/cgroup/helped");
    fs::create_dir(path)?;
    fs::write(path.join("cgroup.procs"), b"0")?;
    let result = test(&File::open(path)?);
    fs::write("/sys/fs/cgroup/cgroup.procs", b"0")?;
    fs::remove_dir(path)?;
    result
}

fn keepalive() -> io::Result<()> {
    let socket = UdpSocket::bind((LOCAL, 0))?;
    socket.set_ttl(33)
}

const DOMAIN: &str = "/proc/sys/kernel/domainname";

/// The error of the programs, `ECONNREFUSED` on most processors.
const REFUSED: i32 = 111;

fn groups(app: &mut App) -> Result<()> {
    member(|group| {
        let hook = Hook::Cgroup(group.as_fd());
        let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
        let btf = Btf::parse(&kernel)?;
        let bind = Hook::LsmCgroup("socket_bind", &btf, group.as_fd());
        let connect = || TcpStream::connect((LOCAL, 5001)).map(drop);
        let make = || UdpSocket::bind((LOCAL, 0)).map(drop);
        let open = || File::open("/dev/null").map(drop);
        let listener = TcpListener::bind((LOCAL, 5001))?;
        for (hook, name, slot, call) in [
            (
                hook,
                "refuse_connect",
                23,
                &connect as &dyn Fn() -> io::Result<()>,
            ),
            (hook, "refuse_create", 24, &make),
            (hook, "refuse_option", 25, &keepalive),
            (hook, "refuse_device", 26, &open),
            (bind, "refuse_bind", 27, &make),
        ] {
            let link = app.install(hook, name)?;
            let refused = call().map_err(|error| error.raw_os_error());
            drop(link);
            assert_eq!(refused, Err(Some(REFUSED)), "{name}");
            app.passed(name, slot, 1)?;
            call()?;
        }

        fs::write(DOMAIN, "before")?;
        let link = app.install(hook, "setting")?;
        fs::write(DOMAIN, "asked")?;
        app.passed("setting", 28, 1)?;
        let refused = fs::read(DOMAIN).map_err(|error| error.raw_os_error());
        drop(link);
        assert_eq!(refused, Err(Some(REFUSED)));
        assert_eq!(fs::read_to_string(DOMAIN)?.trim(), "given");

        let link = app.install(hook, "owner")?;
        UdpSocket::bind((LOCAL, 0))?.send_to(b"rsl!", (LOCAL, 5001))?;
        drop(link);
        app.passed("owner", 36, 1)?;

        let link = app.install(hook, "source")?;
        let client = TcpStream::connect(listener.local_addr()?)?;
        drop(link);
        app.passed("source", 29, 1)?;
        assert_eq!(client.local_addr()?.ip(), Ipv4Addr::new(127, 0, 0, 9));

        let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0))?;
        let link = app.install(hook, "source6")?;
        let client = TcpStream::connect(listener.local_addr()?)?;
        drop(link);
        app.passed("source6", 30, 1)?;
        assert_eq!(client.local_addr()?.port(), 5009);
        Ok(())
    })
}

/// Both ends exchange a TCP option that the programs write and read.
fn options(app: &mut App) -> Result<()> {
    member(|group| {
        let _link = app.install(Hook::Cgroup(group.as_fd()), "connection")?;
        let (mut client, mut server) = connection()?;
        client.write_all(b"x")?;
        server.read_exact(&mut [0])?;
        app.passed("connection, active", 31, 1)?;
        app.passed("connection, passive", 32, 1)?;
        for (name, slot) in [
            ("option reserved", 33),
            ("option written", 34),
            ("option read", 35),
        ] {
            app.clean(name, slot)?;
        }
        Ok(())
    })
}

const NEIGHBOR: [u8; 6] = [2, 0, 0, 0, 0, 2];

fn address(ip: Ipv4Addr) -> libc::sockaddr {
    let mut address = libc::sockaddr {
        sa_family: 2,
        sa_data: [0; 14],
    };
    for (to, from) in address.sa_data[2..].iter_mut().zip(ip.octets()) {
        *to = libc::c_char::from_ne_bytes([from]);
    }
    address
}

/// Look up and use a route to a neighbor on a virtual pair.
fn routes(app: &mut App, loopback: NonZeroU32) -> Result<()> {
    if !present("veth")? {
        writeln!(io::stdout(), "not tested without veth: routes")?;
        return Ok(());
    }
    create("veth", c"rslroute")?;
    let other = fs::read_dir("/sys/class/net")?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("veth"))
        .max()
        .ok_or("missing the other end")?;
    let [here, there] = enable_pair([c"rslroute", &CString::new(other)?])?;

    // Linux adds the IPv6 address and its route a moment later.
    let ready = || fs::read_to_string("/proc/net/if_inet6").map(|all| all.contains("rslroute"));
    for _ in 0..100 {
        if ready()? {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(ready()?, "no IPv6 address");
    let control = UdpSocket::bind((LOCAL, 0))?;
    let fd = control.as_raw_fd();
    let six = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0))?;
    let address6 = libc::in6_ifreq {
        ifr6_addr: libc::in6_addr {
            s6_addr: Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1).octets(),
        },
        ifr6_prefixlen: 64,
        ifr6_ifindex: i32::try_from(here.get())?,
    };

    // SAFETY: Each request reads one complete, initialized structure.
    unsafe {
        if libc::ioctl(six.as_raw_fd(), libc::SIOCSIFADDR as _, &raw const address6) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        let mut interface = request(c"rslroute")?;
        interface.ifr_ifru.ifru_addr = address(Ipv4Addr::new(10, 1, 0, 1));
        if libc::ioctl(fd, libc::SIOCSIFADDR as _, &raw const interface) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        interface.ifr_ifru.ifru_netmask = address(Ipv4Addr::new(255, 255, 255, 0));
        if libc::ioctl(fd, libc::SIOCSIFNETMASK as _, &raw const interface) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        let mut neighbor: libc::arpreq = std::mem::zeroed();
        neighbor.arp_pa = address(Ipv4Addr::new(10, 1, 0, 2));
        neighbor.arp_ha.sa_family = 1;
        for (to, from) in neighbor.arp_ha.sa_data.iter_mut().zip(NEIGHBOR) {
            *to = libc::c_char::from_ne_bytes([from]);
        }

        // Complete and permanent.
        neighbor.arp_flags = 2 | 4;
        for (to, &from) in neighbor.arp_dev.iter_mut().zip(b"rslroute") {
            *to = libc::c_char::from_ne_bytes([from]);
        }
        if libc::ioctl(fd, libc::SIOCSARP as _, &raw const neighbor) != 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    let mut frame = synthetic();
    frame[42..46].copy_from_slice(&here.get().to_ne_bytes());
    app.frame("route", 13, &frame)?;

    let link = app.install(Hook::Tcx(loopback), "forward")?;
    let near = Hook::Tcx(here);
    let ends = [
        app.install(near, "arrived")?,
        Hook::Tcx(there).attach(app.object.program("arrived").ok_or("missing arrived")?)?,
    ];

    // The way, the end where a datagram arrives, and the first and last byte
    // of the link address that it carries. Loopback frames have zeros.
    for (sent, (port, slot, mac)) in [
        (5003, 38, 0x0202),
        (5004, 38, 0x0202),
        (5005, 38, 0x3301),
        (5006, 38, 0),
        (5007, 37, 0),
        (5008, 37, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let before = [app.notes.count(37)?, app.notes.count(38)?];
        control.send_to(&here.get().to_ne_bytes(), (LOCAL, port))?;
        std::thread::sleep(Duration::from_millis(20));
        app.passed(&format!("forward to port {port}"), 18, sent as u64 + 1)?;
        let mut after = before;
        after[slot as usize - 37] += 1;
        assert_eq!(
            [app.notes.count(37)?, app.notes.count(38)?],
            after,
            "{port}"
        );
        assert_eq!(
            app.notes.value(slot)?,
            mac << 16 | u64::from(port),
            "{port}"
        );
    }
    drop((link, ends));
    Ok(())
}
