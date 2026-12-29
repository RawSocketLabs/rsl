//! Hand the object `structures` to the parts of the kernel that it extends,
//! and make each of them call it.

use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::mem::{self, offset_of};
use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Image, MemberValue};
use rsl_ebpf::inspect::{self, Attachment};
use rsl_ebpf::loader::{Arena, ModuleTypes, take};
use rsl_ebpf::program::{AttachOptions, Link, ProgramError, StructOps};
use rsl_ebpf::{ArenaPtr, Plain};

use super::helpers::App;
use super::network::{NEW, attribute, routing};
use super::packets::{allow, enable, pin_thread};
use super::{Result, part, present, unsupported};

const EXCHANGES: usize = 8;

/// Start of the kernel's `scx_cmask`, for up to 64 CPUs.
#[derive(Clone, Copy, Debug, Plain)]
#[repr(C)]
struct Cpus {
    first: u32,
    count: u32,
    words: u32,
    unused: u32,
    bits: u64,
}

#[derive(Clone, Copy, Debug, Plain)]
#[repr(C)]
struct Affinity {
    /// The set that Linux passed last.
    latest: ArenaPtr<Cpus>,

    /// Its bits at that time.
    bits: u64,

    /// The task that it is for.
    thread: u64,
}

pub(super) fn run() -> Result<()> {
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let object = fs::read("/structures.o")?;
    let image = Image::parse(&object)?;
    let mut app = App::load("structures", &image.bind_for(&Globals::default(), &btf)?)?;
    let loopback = enable(c"lo")?;
    part("structures: refusals", || refusals(&mut app, &btf))?;
    part("structures: congestion", || congestion(&mut app, &btf))?;
    part("structures: scheduler", || scheduler(&mut app, &btf))?;
    part("structures: ordered", || ordered(&mut app, &btf))?;
    part("structures: queue", || {
        queue(&mut app, &btf, loopback.get())
    })?;
    part("structures: ring", || ring(&mut app, &btf))?;
    part("structures: device", || device(&mut app, &btf))?;
    part("structures: handshake", || handshake(&mut app, &btf))
}

pub(super) fn attach(app: &mut App, name: &str, types: &Btf<'_>) -> Result<Link> {
    let structure = app
        .object
        .struct_ops(name, types)
        .map_err(|error| format!("preparing {name}: {error}"))?;
    structure
        .attach()
        .map_err(|error| format!("attaching {name}: {error}").into())
}

fn code<T>(result: io::Result<T>) -> Option<i32> {
    result.err().and_then(|error| error.raw_os_error())
}

/// Wait for something that the kernel does in its own time.
pub(super) fn wait(what: &str, mut done: impl FnMut() -> Result<bool>) -> Result<()> {
    let start = Instant::now();
    while !done()? {
        if start.elapsed() > Duration::from_secs(5) {
            return Err(format!("waited too long for {what}").into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

fn refusals(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let object = &mut app.object;
    assert!(matches!(
        object.struct_ops("ABSENT", btf),
        Err(ProgramError::Missing(_))
    ));
    assert!(matches!(
        object.struct_ops("WIDE", btf),
        Err(ProgramError::Structure { .. })
    ));

    // Linux looks for the required functions when it takes the value.
    let Err(ProgramError::Io(error)) = object.struct_ops("PARTIAL", btf) else {
        return Err("a structure without its required functions was taken".into());
    };
    assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
    let unused = object.program("unused").ok_or("missing program")?;
    assert!(unused.fd().is_err(), "a failure releases what it loaded");
    Ok(())
}

/// Send over a new connection that uses the named algorithm, and return the
/// connection.
pub(super) fn connect(name: &str) -> Result<(TcpStream, TcpStream)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let client = TcpStream::connect(listener.local_addr()?)?;
    let (server, _) = listener.accept()?;

    // SAFETY: The name is live and its exact length is passed.
    let status = unsafe {
        libc::setsockopt(
            client.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_CONGESTION,
            name.as_ptr().cast(),
            u32::try_from(name.len())?,
        )
    };
    if status != 0 {
        let error = io::Error::last_os_error();
        return Err(format!("choosing {name}: {error}").into());
    }
    Ok((client, server))
}

/// Size of the congestion window after some traffic.
pub(super) fn window((client, server): &mut (TcpStream, TcpStream)) -> Result<u32> {
    const WINDOW: usize = 80;
    for _ in 0..EXCHANGES {
        client.write_all(&[1; 4096])?;
        server.read_exact(&mut [0; 4096])?;
        server.write_all(&[1])?;
        client.read_exact(&mut [0])?;
    }

    let mut info = [0u8; 104];
    let mut size = u32::try_from(info.len())?;

    // SAFETY: The buffer is live and its size is passed.
    let status = unsafe {
        libc::getsockopt(
            client.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_INFO,
            info.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(u32::from_ne_bytes(info[WINDOW..WINDOW + 4].try_into()?))
}

fn congestion(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    const ALLOWED: &str = "/proc/sys/net/ipv4/tcp_allowed_congestion_control";
    let listed = || Ok::<_, io::Error>(fs::read_to_string(ALLOWED)?.contains("rsl_fixed"));
    let seven = app.object.struct_ops("SEVEN", btf)?;
    let nine = app.object.struct_ops("NINE", btf)?;
    let other = app.object.struct_ops("OTHER", btf)?;
    assert!(!listed()?);

    // A test run could make Linux write to any address in the context.
    let refused = app.program("nine")?.run(&mut [0; 8]);
    assert!(matches!(refused, Err(ProgramError::Mismatch)));
    let link = seven.attach()?;
    assert!(listed()?, "the flag allows every process to use it");
    let Attachment::Structure { map, .. } = link.info()?.attachment else {
        return Err("the link holds no structure".into());
    };
    let map = inspect::map(map)?;
    assert_eq!(map.spec().name, b"SEVEN");

    // The types of the kernel, not of a module.
    let info = map.info()?;
    let types = info.kernel_types.ok_or("no kernel types")?;
    let kernel = inspect::types(types)?;
    let value = info.kernel_value_type.ok_or("no type of the value")?;
    let kernel = Btf::parse(&kernel)?;
    let name = kernel.definition_by_id(value.get())?.name_offset();
    let expected = b"bpf_struct_ops_tcp_congestion_ops".as_slice();
    assert_eq!(kernel.string_at(name), Some(expected));
    assert_eq!(link.info()?.program, None);
    assert_eq!(code(nine.attach()), Some(libc::EEXIST));

    // Connections keep the algorithm that they started with.
    let mut first = connect("rsl_fixed")?;
    assert_eq!(window(&mut first)?, 7);
    assert!(app.notes.count(0)? > 0);
    let refused = link.replace_from(&nine, &nine);
    assert_eq!(code(refused), Some(libc::EPERM));
    link.replace_from(&seven, &nine)?;

    // Linux 7.3 itself cannot replace a structure by the same one.
    link.replace(&nine)?;
    link.replace_from(&nine, &nine)?;
    link.replace(&seven)?;
    compete(&link, &seven, &nine)?;
    let mut second = connect("rsl_fixed")?;
    assert_eq!(window(&mut second)?, 9);
    assert_eq!(window(&mut first)?, 7);
    assert_eq!(code(link.replace(&other)), Some(libc::EINVAL));
    drop(link);
    assert!(connect("rsl_fixed").is_err());
    assert_eq!(window(&mut first)?, 7);

    // It is not for a cgroup, and no kernel registers it for all instead.
    let group = File::open("/sys/fs/cgroup")?;
    let refused = seven.attach_to(&group, &AttachOptions::new());
    assert!(matches!(refused, Err(ProgramError::Io(_))), "{refused:?}");
    assert!(connect("rsl_fixed").is_err());

    // The same structure once more.
    let link = seven.attach()?;
    assert_eq!(window(&mut connect("rsl_fixed")?)?, 7);
    drop(link);

    // Without a link, dropping the registration is what ends it.
    let registration = app.object.register("SEVEN", btf)?;
    assert_eq!(window(&mut connect("rsl_fixed")?)?, 7);
    drop(registration);
    assert!(connect("rsl_fixed").is_err());
    assert!(!listed()?);
    writeln!(io::stdout(), "TCP congestion control")?;
    Ok(())
}

/// Replace the structure in several threads that may not open the present one.
/// The last one there is `last`.
fn compete(link: &Link, first: &StructOps, last: &StructOps) -> Result<()> {
    let race = || -> io::Result<()> {
        // SAFETY: The raw call takes numbers, and changes only this thread.
        // The wrapper of the C library changes all.
        if unsafe { libc::syscall(libc::SYS_setresuid, 1000, 1000, 1000) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let denied = inspect::maps().next().and_then(io::Result::err);
        assert_eq!(code(denied.map_or(Ok(()), Err)), Some(libc::EPERM));
        for _ in 0..20 {
            link.replace(first)?;
            link.replace(last)?;
        }
        Ok(())
    };
    thread::scope(|scope| {
        let threads = [scope.spawn(race), scope.spawn(race), scope.spawn(race)];
        for thread in threads {
            thread.join().map_err(|_| "a check failed")??;
        }
        Ok(link.replace(last)?)
    })
}

fn scheduler(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    /// `SCX_EXIT_UNREG` and `SCX_EXIT_UNREG_BPF`.
    const DROPPED: u64 = 64;
    const STOPPED: u64 = 65;
    let state = || fs::read_to_string("/sys/kernel/sched_ext/state");
    let running = || Ok::<_, io::Error>(state()?.trim() == "enabled");

    let link = attach(app, "FIFO", btf)?;
    assert!(running()?);
    let name = fs::read_to_string("/sys/kernel/sched_ext/root/ops")?;
    assert_eq!(name.trim(), "rsl_fifo");

    // More busy threads than CPUs, so that some lose theirs.
    thread::scope(|scope| {
        for _ in 0..2 * thread::available_parallelism().map_or(1, usize::from) {
            scope.spawn(|| {
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(100) {}
            });
        }
    });
    for (slot, name) in [
        (2, "start"),
        (3, "enqueue"),
        (4, "preempted"),
        (5, "asleep"),
    ] {
        assert!(app.notes.count(slot)? > 0, "{name}");
    }
    drop(link);
    wait("the end of the scheduler", || {
        Ok(state()?.trim() == "disabled")
    })?;
    app.noted("stopped", 7, 1, DROPPED)?;

    // A program ends the scheduler that it is associated with.
    let fifo = app.object.struct_ops("FIFO", btf)?;
    let idle = app.object.struct_ops("IDLE", btf)?;
    let link = fifo.attach()?;
    for (name, structure) in [("stop_idle", &idle), ("stop_running", &fifo)] {
        app.object
            .program_mut(name)
            .ok_or("missing program")?
            .load()?;
        app.program(name)?.associate(structure)?;
    }
    assert!(app.program("stop_idle")?.associate(&fifo).is_err());
    app.program("stop_idle")?.run(&mut [])?;
    thread::sleep(Duration::from_millis(20));
    assert!(running()?, "the other scheduler does not run");
    app.program("stop_running")?.run(&mut [])?;
    wait("the end of the scheduler", || {
        Ok(state()?.trim() == "disabled")
    })?;
    app.noted("stopped", 6, 2, 42)?;
    app.noted("stopped", 7, 2, STOPPED)?;
    drop(link);
    writeln!(io::stdout(), "CPU scheduler")?;
    Ok(())
}

/// Bind this thread to each CPU, and see which set the program gets.
fn affinities(sets: &Arena<Affinity>) -> io::Result<[u64; 2]> {
    // Linux tells a scheduler only about changes, and an earlier test can have
    // left the thread on one CPU.
    allow(&[0, 1])?;

    // SAFETY: The call takes nothing and cannot fail.
    let id = unsafe { libc::gettid() };
    let thread = sets
        .root_ptr()
        .byte_add(offset_of!(Affinity, thread) as u64)
        .cast::<u64>();
    assert!(sets.set(thread, &u64::from(id.unsigned_abs())));
    let mut masks = [0; 2];
    for (cpu, mask) in masks.iter_mut().enumerate() {
        pin_thread(cpu)?;
        *mask = sets.root().bits;
    }
    Ok(masks)
}

/// A scheduler that gets sets of CPUs as pointers into its arena.
fn ordered(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let sets: Arena<Affinity> = take(&mut app.object, "SETS")?;
    let error = app.object.struct_ops("MIXED", btf).err();
    assert!(matches!(error, Some(ProgramError::Shared(name)) if name == "start"));
    let link = match attach(app, "ORDERED", btf) {
        Err(error) if unsupported(error.as_ref()) => {
            writeln!(
                io::stdout(),
                "not tested on this processor: arena arguments"
            )?;
            return Ok(());
        }
        link => link?,
    };
    let name = fs::read_to_string("/sys/kernel/sched_ext/root/ops")?;
    assert_eq!(name.trim(), "rsl_ordered");

    // Another thread, so that this one keeps both CPUs.
    let (sets, masks) = thread::spawn(move || affinities(&sets).map(|masks| (sets, masks)))
        .join()
        .map_err(|_| "the thread panicked")??;

    // One bit for each CPU, in an order that the kernel chooses.
    assert_eq!(masks.map(u64::count_ones), [1, 1], "{masks:?}");
    assert_eq!(masks[0] | masks[1], 0b11, "{masks:?}");
    assert_eq!(app.notes.count(16)?, 2);

    // The host follows the pointer that Linux passed to the program.
    let latest = sets.root().latest;
    assert_eq!(latest.address() >> 32, sets.root_ptr().address() >> 32);
    let set = sets.get(latest).ok_or("the set is not in the arena")?;
    assert_eq!(set.first, 0);
    assert!(set.count >= 2 && set.words >= 1, "{set:?}");
    drop(link);
    wait("the end of the scheduler", || {
        Ok(fs::read_to_string("/sys/kernel/sched_ext/state")?.trim() == "disabled")
    })?;
    assert!(app.notes.count(17)? > 0);
    app.noted("ended", 18, 1, 64)?;
    writeln!(io::stdout(), "CPU scheduler with an arena")?;
    Ok(())
}

/// A packet queue that an interface uses.
pub(super) struct Queue {
    /// A `struct tcmsg` and the name of the queue's kind.
    body: Vec<u8>,
}

impl Queue {
    /// Give the interface a queue of a kind, whose name ends with a zero.
    pub(super) fn add(device: u32, kind: &[u8]) -> Result<Self> {
        const ADD: u16 = 36;
        const KIND: u16 = 1;

        // Family, interface, handle, parent and one more number.
        let root = [0, device, 1 << 16, u32::MAX, 0];
        let mut body: Vec<u8> = root.into_iter().flat_map(u32::to_ne_bytes).collect();
        body.extend(attribute(KIND, kind));
        routing(ADD, NEW, &body).map_err(|error| format!("adding the queue: {error}"))?;
        Ok(Self { body })
    }

    pub(super) fn remove(self) -> Result<()> {
        const REMOVE: u16 = 37;
        routing(REMOVE, 0, &self.body)
            .map_err(|error| format!("removing the queue: {error}").into())
    }
}

fn queue(app: &mut App, btf: &Btf<'_>, device: u32) -> Result<()> {
    let link = attach(app, "HOLE", btf)?;
    let queue = Queue::add(device, b"rsl_hole\0")?;
    app.noted("prepare", 9, 1, 1)?;
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.set_read_timeout(Some(Duration::from_millis(50)))?;
    let _ = socket.send_to(b"hello", socket.local_addr()?);
    assert!(socket.recv(&mut [0; 8]).is_err(), "the queue drops packets");

    // Ethernet, IPv4 and UDP headers before the data.
    app.noted("refuse", 8, 1, 14 + 20 + 8 + 5)?;
    queue.remove()?;
    wait("the end of the queue", || Ok(app.notes.count(10)? == 1))?;
    socket.send_to(b"hello", socket.local_addr()?)?;
    assert_eq!(socket.recv(&mut [0; 8])?, 5);
    drop(link);
    writeln!(io::stdout(), "packet queue")?;
    Ok(())
}

/// Make an `io_uring` whose loop a program may take over, for four requests.
pub(super) fn new_ring(flags: u32) -> Result<OwnedFd> {
    const FLAGS: usize = 2;
    const SINGLE_ISSUER: u32 = 1 << 12;
    const DEFER_TASKRUN: u32 = 1 << 13;
    let mut settings = [0u32; 30];
    settings[FLAGS] = SINGLE_ISSUER | DEFER_TASKRUN | flags;

    // SAFETY: The settings have the size of struct io_uring_params. The
    // result is a new descriptor.
    unsafe {
        let fd = libc::syscall(libc::SYS_io_uring_setup, 4, settings.as_mut_ptr());
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(OwnedFd::from_raw_fd(i32::try_from(fd)?))
    }
}

/// Wait for results, which runs the ring's loop.
pub(super) fn enter(ring: &OwnedFd) -> Result<()> {
    const GET_EVENTS: u32 = 1;

    // SAFETY: Without a signal mask, this takes only numbers.
    let status = unsafe {
        let none = std::ptr::null::<c_void>();
        let fd = ring.as_raw_fd();
        libc::syscall(libc::SYS_io_uring_enter, fd, 0, 0, GET_EVENTS, none, 0)
    };
    if status < 0 {
        return Err(format!("entering the ring: {}", io::Error::last_os_error()).into());
    }
    Ok(())
}

fn ring(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let ring = new_ring(0)?;

    // Descriptor zero is the console, which is no ring.
    let wrong = app.object.struct_ops("LOOP", btf)?;
    assert!(wrong.attach().is_err());
    set(app, "LOOP", "ring_fd", ring.as_raw_fd().into())?;
    let link = attach(app, "LOOP", btf)?;
    enter(&ring)?;
    app.noted("step", 11, 2, 0)?;
    drop(link);
    writeln!(io::stdout(), "io_uring loop")?;
    Ok(())
}

/// Set a number that is known only now.
pub(super) fn set(app: &mut App, name: &str, member: &str, value: i128) -> Result<()> {
    let structure = app.object.structure_mut(name).ok_or("missing structure")?;
    let value = MemberValue::Integer(value);
    structure.members.insert(member.into(), value);
    Ok(())
}

const PRODUCT: u32 = 0x5678;

/// An input device that this process plays.
pub(super) struct Input {
    /// Where the kernel's requests come from and the reports go to.
    pub control: File,

    /// The kernel's number of the device.
    pub number: u32,
}

impl Input {
    /// Make a device with reports of 4 bytes: one to read, one to write and
    /// one with settings. There is none without the module `uhid`.
    pub(super) fn new() -> Result<Option<Self>> {
        const CREATE: u32 = 11;
        const DESCRIPTION: [u8; 29] = [
            0x06, 0x00, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08,
            0x95, 0x04, 0x09, 0x01, 0x81, 0x02, 0x09, 0x01, 0x91, 0x02, 0x09, 0x01, 0xb1, 0x02,
            0xc0,
        ];
        const DEVICES: &str = "/sys/bus/hid/devices";
        if !present("uhid")? {
            writeln!(io::stdout(), "not tested without uhid: HID")?;
            return Ok(None);
        }

        // SAFETY: The path is terminated and the device number belongs to uhid.
        let status = unsafe {
            let device = libc::makedev(10, 239);
            libc::mknod(c"/uhid".as_ptr(), libc::S_IFCHR | 0o600, device)
        };
        if status != 0 && !Path::new("/uhid").try_exists()? {
            return Err("making /uhid failed".into());
        }
        let mut control = File::options().read(true).write(true).open("/uhid")?;

        // Name, path and serial number, then the sizes, bus, IDs and description.
        let mut create = CREATE.to_ne_bytes().to_vec();
        create.extend(b"rsl");
        create.resize(4 + 128 + 64 + 64, 0);
        create.extend(u16::try_from(DESCRIPTION.len())?.to_ne_bytes());
        create.extend(3u16.to_ne_bytes());
        create.extend(
            [0x1234, PRODUCT, 0, 0]
                .into_iter()
                .flat_map(u32::to_ne_bytes),
        );
        create.extend(DESCRIPTION);
        control.write_all(&create)?;
        let mut number = None;
        wait("the input device", || {
            let entry = fs::read_dir(DEVICES)?.next().transpose()?;
            number = entry
                .and_then(|entry| entry.file_name().into_string().ok())
                .filter(|name| Path::new(DEVICES).join(name).join("driver").exists())
                .and_then(|name| u32::from_str_radix(name.rsplit('.').next()?, 16).ok());
            Ok(number.is_some())
        })?;
        let number = number.ok_or("no device")?;
        Ok(Some(Self { control, number }))
    }

    /// Send a report from the device to the kernel.
    pub(super) fn report(&mut self, data: [u8; 4]) -> io::Result<()> {
        const INPUT: u32 = 12;
        let mut input = INPUT.to_ne_bytes().to_vec();
        input.extend(4u16.to_ne_bytes());
        input.extend(data);
        self.control.write_all(&input)
    }
}

fn device(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let Some(mut input) = Input::new()? else {
        return Ok(());
    };
    set(app, "DEVICE", "hid_id", input.number.into())?;
    let link = attach(app, "DEVICE", btf)?;
    wait("the new description", || Ok(app.notes.count(13)? > 0))?;
    assert_eq!(app.notes.value(13)?, u64::from(PRODUCT));

    // Attaching connects the device again, which takes a moment.
    wait("the report", || {
        input.report([1, 2, 3, 4])?;
        Ok(app.notes.count(12)? > 0)
    })?;
    assert_eq!(app.notes.value(12)?, 0x0102_0304);
    drop(link);
    writeln!(io::stdout(), "HID device")?;
    Ok(())
}

/// Open a connection of the family `AF_SMC` on the loopback interface, which
/// asks the module's structure what to offer.
fn handshake(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    const CONTROL: &str = "/proc/sys/net/smc/hs_ctrl";
    let Ok(types) = ModuleTypes::open("smc") else {
        writeln!(
            io::stdout(),
            "not tested without smc: structures of modules"
        )?;
        return Ok(());
    };
    let types = types.parse(btf)?;
    assert!(matches!(
        app.object.struct_ops("HANDSHAKE", btf),
        Err(ProgramError::Structure { .. })
    ));

    // The module refuses links.
    let linked = app.object.struct_ops("HANDSHAKE", &types)?;
    assert_eq!(code(linked.attach()), Some(libc::EOPNOTSUPP));
    let registration = app.object.register("HANDSHAKE", &types)?;
    fs::write(CONTROL, "rsl_smc")?;

    // The module gives up with this error when other work interrupts its wait.
    let mut opened = smc();
    for _ in 0..5 {
        if opened.as_ref().map_err(io::Error::kind) != Err(io::ErrorKind::Interrupted) {
            break;
        }
        opened = smc();
    }
    opened.map_err(|error| format!("connecting with SMC: {error}"))?;
    assert!(app.notes.count(14)? > 0);
    assert!(app.notes.count(15)? > 0);
    fs::write(CONTROL, "\n")?;
    drop(registration);
    assert!(fs::write(CONTROL, "rsl_smc").is_err());
    writeln!(io::stdout(), "SMC handshake")?;
    Ok(())
}

fn smc() -> io::Result<()> {
    const FAMILY: i32 = 43;
    let size = u32::try_from(size_of::<libc::sockaddr_in>()).expect("short address");

    // SAFETY: The address is an integer structure that is valid when zeroed,
    // it stays live, and its size is passed. Descriptors are new.
    unsafe {
        let mut address: libc::sockaddr_in = mem::zeroed();
        address.sin_family = 2;
        address.sin_addr.s_addr = u32::from_ne_bytes([127, 0, 0, 1]);
        address.sin_port = 7777u16.to_be();
        let address = (&raw const address).cast();
        let mut sockets = Vec::new();
        for _ in 0..2 {
            let fd = libc::socket(FAMILY, libc::SOCK_STREAM, 0);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            sockets.push(OwnedFd::from_raw_fd(fd));
        }
        let [server, client] = [sockets[0].as_raw_fd(), sockets[1].as_raw_fd()];
        if libc::bind(server, address, size) != 0
            || libc::listen(server, 1) != 0
            || libc::connect(client, address, size) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
