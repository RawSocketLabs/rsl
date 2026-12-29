//! Replace functions of loaded programs and whole programs, and check that
//! the originals come back.

use std::error::Error;
use std::fs::{self, File};
use std::hint::spin_loop;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsFd, OwnedFd};
use std::time::{Duration, Instant};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::inspect::Attachment;
use rsl_ebpf::program::{Counter, Hook, Link, ProgramError, Sampling};

use super::helpers::{App, member};
use super::network::{connection, insert, shared, socket_map};
use super::packets::{cgroups, enable, synthetic};
use super::structures::wait;
use super::{Result, netlink, part};

/// Any port of the loopback interface.
const LOCAL: (Ipv4Addr, u16) = (Ipv4Addr::LOCALHOST, 0);

/// `XDP_DROP`, `XDP_PASS` and `XDP_TX`.
const DROP: u32 = 1;
const PASS: u32 = 2;
const TRANSMIT: u32 = 3;

/// Kinds of program that Linux runs on one packet, with the number of each
/// replacement, and the results of the original and of the replacement.
const PACKETS: [(&str, u32, u32, u32); 13] = [
    ("packet", 10, 0, 2),
    ("leaving", 11, 0, 2),
    ("virtual_device", 12, 0, 2),
    ("classify", 13, 0, 2),
    ("act", 14, 0, 2),
    ("route_in", 15, 0, 2),
    ("route_out", 16, 0, 2),
    ("route_transmit", 17, 0, 2),
    ("group_in", 19, 1, 0),
    ("group_out", 20, 1, 0),
    ("copy", 21, 64, 0),
    ("dissect", 22, 0, 2),
    ("filter", 23, 1, 0),
];

/// Put the program `new` of one object in place of a function of another.
fn replace(new: &mut App, name: &str, old: &App, program: &str, function: &str) -> Result<Link> {
    let program = old.program(program)?;
    new.install(Hook::BpfFunction { function, program }, name)
}

/// Run a program on a packet, and return its verdict and its note.
fn run(app: &App, name: &str, slot: u32) -> Result<(u32, u64)> {
    let verdict = app
        .program(name)?
        .test_run(&synthetic(), &mut [0; 128])?
        .return_value;
    Ok((verdict, app.notes.value(slot)?))
}

pub(super) fn run_all() -> Result<()> {
    enable(c"lo")?;
    cgroups()?;
    let object = fs::read("/replace.o")?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let kernel = Btf::parse(&kernel)?;
    let plan = Image::parse(&object)?.bind_for(&Globals::default(), &kernel)?;
    let mut old = App::load("old", &plan)?;
    let alone = [
        "first", "second", "third", "narrow", "asked", "segment", "share",
    ];

    // The others are loaded where they are attached.
    for name in alone.into_iter().chain(PACKETS.map(|(name, ..)| name)) {
        let program = old.object.program_mut(name).ok_or("missing program")?;
        program.load().map_err(|error| format!("{name}: {error}"))?;
    }
    let mut new = App::load("new", &plan)?;
    assert_eq!(run(&old, "first", 0)?, (PASS, 41));

    // One function at a time. The other program has a copy of its own.
    let judge = replace(&mut new, "harsh", &old, "first", "judge")?;
    assert_eq!(run(&old, "first", 0)?, (PASS, 500));
    assert_eq!(run(&old, "second", 1)?, (PASS, 41));
    let info = judge.info()?.attachment;
    let target = old.program("first")?.info()?.id;
    assert!(
        matches!(info, Attachment::Function { kind: None, object, .. } if object == target),
        "{info:?}"
    );
    let quiet = replace(&mut new, "loud", &old, "first", "quiet")?;
    let decide = replace(&mut new, "refuse", &old, "first", "decide")?;
    assert_eq!(run(&old, "first", 0)?, (DROP, 500));
    new.noted("loud", 2, 1, 5)?;
    new.noted("refuse", 3, 1, synthetic().len().try_into()?)?;

    // A loaded replacement can also serve the second program.
    let hook = Hook::BpfFunction {
        function: "decide",
        program: old.program("second")?,
    };
    let refuse = new.object.program("refuse").ok_or("missing program")?;
    let again = hook.attach(refuse)?;
    assert_eq!(run(&old, "second", 1)?, (DROP, 41));
    drop((judge, quiet, decide, again));
    assert_eq!(run(&old, "first", 0)?, (PASS, 41));
    assert_eq!(run(&old, "second", 1)?, (PASS, 41));

    // The result keeps the type that the caller expects.
    assert_eq!(run(&old, "narrow", 7)?, (PASS, 7));
    let wide = replace(&mut new, "wide", &old, "narrow", "byte")?;
    assert_eq!(run(&old, "narrow", 7)?, (PASS, 300 % 256));
    drop(wide);

    // A structure of another size is also refused for a second program.
    let hook = Hook::BpfFunction {
        function: "measure",
        program: old.program("third")?,
    };
    let harsh = new.object.program("harsh").ok_or("missing program")?;
    assert!(matches!(hook.attach(harsh), Err(ProgramError::Resized(name)) if name == "Visit"));

    // What does not fit is refused, by Linux or before it.
    for (name, function) in [("misfit", "decide"), ("greedy", "judge")] {
        let program = old.program("first")?;
        let hook = Hook::BpfFunction { function, program };
        let Err(error) = hook.install(&mut new.object, name) else {
            return Err(format!("{name} replaced {function}").into());
        };
        match error {
            ProgramError::Resized(ref structure) if name == "greedy" => {
                assert_eq!(structure, "Visit");
            }
            ProgramError::Verify { .. } if name == "misfit" => {}
            error => return Err(format!("{name}: {error}").into()),
        }
    }
    writeln!(io::stdout(), "replaced functions of a running program")?;

    let link = replace(&mut new, "instead", &old, "first", "first")?;
    assert_eq!(run(&old, "first", 0)?.0, TRANSMIT);
    new.noted("instead", 4, 1, 0)?;
    drop(link);
    assert_eq!(run(&old, "first", 0)?.0, PASS);
    part("replace: packets", || packets(&old, &mut new))?;
    part("replace: calls", || calls(&mut old, &mut new))?;
    part("replace: observers", || observers(&mut old, &mut new))?;
    part("replace: segment", || segment(&old, &mut new))?;
    part("replace: unnamed", || unnamed(&old, &mut new))?;
    part("replace: from_c", || from_c(&mut new))
}

/// Replace a whole program and look at the results of Linux's test runs.
fn packets(old: &App, new: &mut App) -> Result<()> {
    for (name, slot, before, after) in PACKETS {
        let program = old.program(name)?;
        let frame = synthetic();

        // This hook sees a packet without its Ethernet header.
        let input = if name == "filter" {
            &frame[14..]
        } else {
            &frame[..]
        };
        let result = || -> Result<u32> {
            let mut output = [0; 128];
            let run = program.test_run(input, &mut output);
            Ok(run
                .map_err(|error| format!("{name}: {error}"))?
                .return_value)
        };
        assert_eq!(result()?, before, "{name}");
        let replacement = format!("new_{name}");
        let link = replace(new, &replacement, old, name, name)?;
        assert_eq!(result()?, after, "{name}");
        new.noted(&replacement, slot, 1, 0)?;
        drop(link);
        assert_eq!(result()?, before, "{name}");
    }
    writeln!(io::stdout(), "replaced programs for packets of 13 kinds")?;
    Ok(())
}

/// Replace attached programs that allow something by others that refuse it.
fn calls(old: &mut App, new: &mut App) -> Result<()> {
    type Call<'a> = &'a dyn Fn() -> io::Result<()>;
    let mut judge = |old: &App, name: &str, slot: u32, code: i32, call: Call<'_>| -> Result<()> {
        call().map_err(|error| format!("{name}: {error}"))?;
        let replacement = format!("new_{name}");
        let link = replace(new, &replacement, old, name, name)?;
        let refused = call().map_err(|error| error.raw_os_error());
        assert_eq!(refused, Err(Some(code)), "{name}");
        assert!(new.notes.count(slot)? > 0, "{replacement} did not run");
        drop(link);
        call().map_err(|error| format!("{name} afterwards: {error}"))?;
        writeln!(io::stdout(), "{replacement} refused with {code}")?;
        Ok(())
    };

    let listener = TcpListener::bind(LOCAL)?;
    let address = listener.local_addr()?;
    let connect = || TcpStream::connect(address).map(drop);
    let make = || UdpSocket::bind(LOCAL).map(drop);
    let option = || UdpSocket::bind(LOCAL)?.set_ttl(33);
    let setting = || fs::read("/proc/sys/kernel/domainname").map(drop);
    let device = || File::open("/dev/null").map(drop);
    member(|group| {
        for (name, slot, call) in [
            ("create", 24, &make as Call<'_>),
            ("connect", 25, &connect),
            ("option", 26, &option),
            ("setting", 27, &setting),
            ("device", 28, &device),
        ] {
            let _link = old.install(Hook::Cgroup(group.as_fd()), name)?;
            judge(old, name, slot, libc::EPERM, call)?;
        }
        Ok(())
    })?;

    let receiver = shared(4200)?;
    receiver.set_read_timeout(Some(Duration::from_millis(100)))?;
    let (port, sender) = (receiver.local_addr()?, UdpSocket::bind(LOCAL)?);
    let datagram = || {
        sender.send_to(b"rsl!", port)?;
        receiver.recv(&mut [0; 8]).map(drop)
    };
    old.program("share")?.attach_socket(receiver.as_fd())?;
    judge(old, "share", 29, libc::EAGAIN, &datagram)?;

    let namespace = File::open("/proc/self/ns/net")?;
    let link = old.install(Hook::Namespace(namespace.as_fd()), "lookup")?;
    judge(old, "lookup", 30, libc::ECONNREFUSED, &connect)?;
    drop(link);

    // A socket keeps what its program decided, so each call makes new ones.
    let other = |error: Box<dyn Error>| io::Error::other(error.to_string());
    let stream = |map: &OwnedFd, receives: bool| {
        let (mut client, mut server) = connection().map_err(other)?;
        let socket = if receives { &server } else { &client };
        insert(map, socket).map_err(other)?;
        client.write_all(b"hello")?;
        server.read_exact(&mut [0; 5])
    };
    for (name, slot, code, receives) in [
        ("message", 31, libc::EACCES, false),
        ("data", 32, libc::EAGAIN, true),
    ] {
        let map = socket_map()?;
        let _link = old.install(Hook::SocketMap(map.as_fd()), name)?;
        judge(old, name, slot, code, &|| stream(&map, receives))?;
    }
    Ok(())
}

/// Replace attached programs that only observe.
fn observers(old: &mut App, new: &mut App) -> Result<()> {
    let call = || {
        // SAFETY: The call takes nothing and cannot fail.
        unsafe { libc::syscall(libc::SYS_getppid) };
        Ok(())
    };
    let spin = || {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(50) {
            spin_loop();
        }
        Ok(())
    };
    let connect = || connection().map(drop);
    let sampling = Sampling::period(Counter::TaskClock, 1_000_000)?;
    member(|group| {
        for (name, slot, hook, trigger) in [
            (
                "probe",
                33,
                Hook::KProbe(system_call!("getppid")),
                &call as &dyn Fn() -> Result<()>,
            ),
            ("sample", 34, Hook::PerfEvent(sampling), &spin),
            ("event", 35, Hook::RawTracePoint("sys_enter"), &call),
            ("connection", 36, Hook::Cgroup(group.as_fd()), &connect),
        ] {
            let _observer = old.install(hook, name)?;
            let replacement = format!("new_{name}");
            let link = replace(new, &replacement, old, name, name)?;
            trigger()?;
            drop(link);
            let count = new.notes.count(slot)?;
            assert!(count > 0, "{replacement} did not run");
            trigger()?;
            assert_eq!(new.notes.count(slot)?, count, "{replacement} still runs");
            writeln!(io::stdout(), "{replacement} observed {count} events")?;
        }
        Ok(())
    })
}

/// Replace the program of a route for segments.
fn segment(old: &App, new: &mut App) -> Result<()> {
    if !netlink::modules(&["veth"], "replacing a program for segments")? {
        return Ok(());
    }
    let near = Ipv4Addr::new(10, 97, 0, 1);
    let pair = netlink::pair("rslnew", near, Ipv6Addr::new(0xfd97, 0, 0, 0, 0, 0, 0, 1))?;
    fs::write("/proc/sys/net/ipv6/conf/all/forwarding", "1")?;
    let route = netlink::segment(pair, old.program("segment")?)?;
    let link = replace(new, "new_segment", old, "segment", "segment")?;
    netlink::to_segment(pair)?;
    wait("the replaced segment", || Ok(new.notes.count(18)? == 1))?;
    drop(link);
    assert_eq!(old.notes.count(37)?, 0);
    netlink::to_segment(pair)?;
    wait("the original segment", || Ok(old.notes.count(37)? == 1))?;
    new.noted("new_segment", 18, 1, 0)?;
    route.detach()?;
    Ok(())
}

/// Replace a function of a program whose own context has no name.
fn unnamed(old: &App, new: &mut App) -> Result<()> {
    let program = old.program("asked")?;
    program.run(&mut [])?;
    old.noted("asked", 9, 1, 40)?;
    let link = replace(new, "odd", old, "asked", "answer")?;
    program.run(&mut [])?;
    old.noted("asked", 9, 2, 41)?;
    drop(link);
    program.run(&mut [])?;
    old.noted("asked", 9, 3, 40)
}

/// Replace a function that Clang compiled.
fn from_c(new: &mut App) -> Result<()> {
    let bytes = fs::read("/native.o")?;
    let mut object = Image::parse(&bytes)?.bind(&Globals::default())?.load()?;
    let program = object.program_mut("judging").ok_or("missing judging")?;
    program.load()?;
    let program = program.fd()?;
    let result =
        || -> Result<u32> { Ok(program.test_run(&synthetic(), &mut [0; 128])?.return_value) };
    assert_eq!(result()?, 41);
    let function = "judged_in_c";
    let hook = Hook::BpfFunction { function, program };
    let link = new.install(hook, "from_rust")?;

    // The replacement returns -9.
    assert_eq!(result()?, u32::MAX - 8);
    new.noted("from_rust", 8, 1, 40)?;
    drop(link);
    assert_eq!(result()?, 41);
    writeln!(io::stdout(), "replaced a function that Clang compiled")?;
    Ok(())
}
