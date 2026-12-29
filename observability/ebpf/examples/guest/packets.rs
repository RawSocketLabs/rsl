//! A fresh VM with no network adapter. Count one UDP exchange at a
//! time on loopback, or test driver XDP on a guest-local TAP device.

use std::ffi::CStr;
use std::fs::{self, File};
use std::io::{self, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Image, Prepared};
use rsl_ebpf::loader::{Object, PerCpuCounters, counter, take};
use rsl_ebpf::program::{Hook, Link, ProgramError, UdpFilter, XdpMode, unload};

use super::{Result, mount, part};

pub(super) const PAYLOAD: &[u8; 22] = b"rsl observable packet!";
const IPV4: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));

pub(super) fn request(name: &CStr) -> Result<libc::ifreq> {
    // SAFETY: A zeroed Linux ifreq has valid integer fields and a
    // terminated device name. Both names in this fixture fit.
    let mut request: libc::ifreq = unsafe { std::mem::zeroed() };
    assert!(name.to_bytes().len() < request.ifr_name.len());
    for (dst, &src) in request.ifr_name.iter_mut().zip(name.to_bytes()) {
        *dst = libc::c_char::try_from(src)?;
    }
    Ok(request)
}

/// Bring an interface up and return its index.
pub(super) fn enable(name: &CStr) -> Result<NonZeroU32> {
    // SAFETY: The name is a live NUL-terminated string.
    let index = NonZeroU32::new(unsafe { libc::if_nametoindex(name.as_ptr()) })
        .ok_or_else(io::Error::last_os_error)?;
    let ctl = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    let fd = ctl.as_raw_fd();
    let mut request = request(name)?;

    // SAFETY: Both ioctls use a writable Linux ifreq. The first
    // initializes the flags field before it is read.
    unsafe {
        if libc::ioctl(fd, libc::SIOCGIFFLAGS as _, &raw mut request) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        request.ifr_ifru.ifru_flags |= i16::try_from(libc::IFF_UP)?;
        if libc::ioctl(fd, libc::SIOCSIFFLAGS as _, &raw mut request) != 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(index)
}

/// Exercise the driver attachment on a fresh virtual Ethernet device.
/// No peer, host interface, addresses or routes are required.
pub(super) fn driver() -> Result<()> {
    let mut tap = File::options()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open("/dev/net/tun")
        .map_err(|e| format!("opening TAP in guest: {e}. Check CONFIG_TUN and --module"))?;
    let mut setup = request(c"rsl0")?;
    let flags = u16::try_from(libc::IFF_TAP | libc::IFF_NO_PI | libc::IFF_TUN_EXCL)?;
    setup.ifr_ifru.ifru_flags = i16::from_ne_bytes(flags.to_ne_bytes());

    // SAFETY: TUNSETIFF reads and writes a complete, initialized ifreq.
    if unsafe { libc::ioctl(tap.as_raw_fd(), libc::TUNSETIFF, &raw mut setup) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let index = enable(c"rsl0")?;
    let bytes = fs::read("/driver.o")?;
    let mut object = Image::parse(&bytes)?.bind(&Globals::default())?.load()?;
    let counts: PerCpuCounters = take(&mut object, "PACKETS")?;
    let link = Hook::Xdp(index, XdpMode::Driver)
        .install(&mut object, "device")
        .map_err(|e| format!("attaching driver XDP on guest TAP: {e}"))?;
    drop(object);
    let frame = synthetic();
    for _ in 0..32 {
        assert_eq!(tap.write(&frame)?, frame.len());
    }
    assert_eq!(counter(&counts, 1)?, 32);
    drop(link);
    assert_eq!(tap.write(&frame)?, frame.len());
    assert_eq!(counter(&counts, 1)?, 32);
    let received = fs::read_to_string("/sys/class/net/rsl0/statistics/rx_packets")?;
    assert_eq!(received.trim(), "33");
    writeln!(
        io::stdout().lock(),
        "TAP XDP driver attached=32 after_detach=32 received=33"
    )?;
    Ok(())
}

fn exchange(receiver: &UdpSocket) -> Result<()> {
    let target = receiver.local_addr()?;
    let sender = UdpSocket::bind((target.ip(), 0))?;
    receiver.set_read_timeout(Some(Duration::from_secs(1)))?;
    assert_eq!(sender.send_to(PAYLOAD, target)?, PAYLOAD.len());
    let mut buf = [0; 128];
    let (len, source) = receiver.recv_from(&mut buf)?;
    assert_eq!(source, sender.local_addr()?);
    assert_eq!(&buf[..len], PAYLOAD);
    Ok(())
}

/// A UDP datagram over IPv4 in an Ethernet frame.
pub(super) fn synthetic() -> [u8; 64] {
    let mut frame = [0u8; 64];
    frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());
    frame[14..34].copy_from_slice(&[
        0x45, 0, 0, 50, 0, 0, 0, 0, 64, 17, 0, 0, 127, 0, 0, 1, 127, 0, 0, 1,
    ]);
    frame[34..42].copy_from_slice(&[0x13, 0x88, 0x13, 0x89, 0, 30, 0, 0]);
    frame[42..].copy_from_slice(PAYLOAD);
    frame
}

fn run_frames(plan: &Prepared<'_>) -> Result<()> {
    let mut object = plan.load()?;
    let counts: PerCpuCounters = take(&mut object, "PACKETS")?;
    let frame = synthetic();
    let mut output = [0; 128];
    for (name, slot, decision) in [
        ("receive", 0, u32::MAX),
        ("device", 1, 2),
        ("incoming", 2, u32::MAX),
        ("downstream", 3, u32::MAX),
        ("outgoing", 4, u32::MAX),
        ("group_in", 5, 1),
        ("group_out", 6, 1),
    ] {
        let program = object.program_mut(name).ok_or("missing packet program")?;
        assert!(matches!(program.fd(), Err(ProgramError::Unloaded)));
        program.load()?;
        assert!(matches!(program.load(), Err(ProgramError::Loaded)));
        assert!(program.fd()?.test_run(&frame[..13], &mut output).is_err());
        let initial = counter(&counts, slot)
            .map_err(|e| format!("reading initial {name} per-CPU counter: {e}"))?;
        assert_eq!(initial, 0);
        let run = program
            .fd()?
            .test_run(&frame, &mut output)
            .map_err(|e| format!("test run {name}: {e}"))?;
        assert_eq!(run.return_value, decision, "{name}");
        assert!(run.data.ends_with(PAYLOAD), "{name}");
        assert_eq!(counter(&counts, slot)?, 1, "{name}");
        writeln!(
            io::stdout().lock(),
            "{name} return={} bytes={} duration_ns={}",
            run.return_value,
            run.data.len(),
            run.duration_ns
        )?;
        if name == "device" {
            // An undersized buffer fails after the program ran. An
            // automatic retry would double-count this synthetic packet.
            let Err(ProgramError::Io(error)) = program.fd()?.test_run(&frame, &mut [0; 8]) else {
                return Err("expected short packet output error".into());
            };
            assert_eq!(error.raw_os_error(), Some(libc::ENOSPC));
            assert_eq!(counter(&counts, slot)?, 2);
        }
        unload(program)?;
    }
    Ok(())
}

pub(super) fn pin_thread(cpu: usize) -> io::Result<()> {
    allow(&[cpu])
}

/// Let this thread run on these CPUs only.
pub(super) fn allow(cpus: &[usize]) -> io::Result<()> {
    assert!(cpus.iter().all(|&cpu| cpu < 2));

    // SAFETY: The VM has exactly two CPUs. Both fit in cpu_set_t,
    // which consists solely of mask words. PID zero selects this thread.
    let result = unsafe {
        let mut mask: libc::cpu_set_t = std::mem::zeroed();
        for &cpu in cpus {
            libc::CPU_SET(cpu, &mut mask);
        }
        libc::sched_setaffinity(0, size_of_val(&mask), &raw const mask)
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn cpu_samples(plan: &Prepared<'_>, timed: bool) -> Result<()> {
    pin_thread(0)?;
    let mut object = plan.load()?;
    let counts: PerCpuCounters = take(&mut object, "PACKETS")?;
    let alone = counts.cpus() == [0];
    if !alone {
        assert_eq!(counts.cpus(), [0, 1]);
    }
    let program = object.program_mut("device").ok_or("missing XDP program")?;
    program.load()?;
    let frame = synthetic();
    for cpu in [0, 1, 1] {
        pin_thread(if alone { 0 } else { cpu })?;
        program.fd()?.test_run(&frame, &mut [0; 128])?;
    }
    pin_thread(0)?;
    if alone {
        assert_eq!(counts.get(1, 0)?, 3);
        writeln!(
            io::stdout(),
            "not tested with one CPU: reading from another"
        )?;
        return Ok(());
    }
    let mut values = [0; 2];
    counts.read(1, &mut values)?;
    assert_eq!(values, [1, 2]);
    assert_eq!(counter(&counts, 1)?, 3);
    assert_eq!(counts.get(1, 0)?, 1);
    assert_eq!(counts.get(1, 1)?, 2);
    assert!(counts.get(1, 2).is_err());
    assert!(counts.read(7, &mut values).is_err());
    assert!(counts.read(1, &mut [0]).is_err());
    assert!(counts.read(1, &mut [0; 3]).is_err());
    writeln!(
        io::stdout().lock(),
        "per-CPU values={values:?} total=3 reader_cpu=0"
    )?;

    if timed {
        return time_counters(&counts);
    }
    std::thread::scope(|scope| {
        for (slot, expected) in [(0, [0, 0]), (1, [1, 2])] {
            let counts = &counts;
            scope.spawn(move || {
                pin_thread(slot as usize).unwrap();
                let mut sample = [u64::MAX; 2];
                for _ in 0..128 {
                    counts.read(slot, &mut sample).unwrap();
                    assert_eq!(sample, expected);
                    assert_eq!(counter(counts, slot).unwrap(), expected.iter().sum());
                }
            });
        }
    });
    Ok(())
}

fn time_counters(counts: &PerCpuCounters) -> Result<()> {
    const READS: u32 = 2048;
    for pair in 0..11 {
        for packed in [pair % 2 == 1, pair % 2 == 0] {
            let read = || -> io::Result<u64> {
                if packed {
                    counter(counts, 1)
                } else {
                    Ok(counts.get(1, 0)?.saturating_add(counts.get(1, 1)?))
                }
            };
            for _ in 0..128 {
                assert_eq!(read()?, 3);
            }
            let start = Instant::now();
            for _ in 0..READS {
                assert_eq!(read()?, 3);
            }
            let elapsed = start.elapsed().as_nanos();
            writeln!(
                io::stdout().lock(),
                "reads={READS} packed={} total=3 loop_ns={elapsed}",
                u8::from(packed)
            )?;
        }
    }
    Ok(())
}

fn sockets(plan: &Prepared<'_>) -> Result<()> {
    for address in [IPV4, SocketAddr::from((Ipv6Addr::LOCALHOST, 0))] {
        let mut object = plan.load()?;
        let counts: PerCpuCounters = take(&mut object, "PACKETS")?;
        let busy = UdpSocket::bind(address)?;
        assert!(
            UdpFilter(busy.local_addr()?)
                .install(&mut object, "receive")
                .is_err()
        );
        assert!(matches!(
            object.program("receive").unwrap().fd(),
            Err(ProgramError::Unloaded)
        ));
        assert!(matches!(
            UdpFilter(address).install(&mut object, "incoming"),
            Err(ProgramError::Mismatch)
        ));
        let receiver = UdpFilter(address).install(&mut object, "receive")?;
        let bound = receiver.local_addr()?;
        let copy = receiver.try_clone()?;
        drop((receiver, object));
        exchange(&copy)?;
        assert_eq!(counter(&counts, 0)?, 1);
        drop(copy);
        exchange(&UdpSocket::bind(bound)?)?;
        assert_eq!(counter(&counts, 0)?, 1);
        writeln!(
            io::stdout().lock(),
            "socket {} attached=1 after_close=1",
            bound.ip()
        )?;
    }
    Ok(())
}

fn links(plan: &Prepared<'_>, index: NonZeroU32, group: &File) -> Result<()> {
    let mut object = plan.load()?;
    let counts: PerCpuCounters = take(&mut object, "PACKETS")?;
    let receiver = UdpSocket::bind(IPV4)?;
    let xdp = Hook::Xdp(index, XdpMode::Generic);
    assert!(matches!(
        xdp.install(&mut object, "incoming"),
        Err(ProgramError::Mismatch)
    ));
    assert!(
        Hook::Tcx(NonZeroU32::MAX)
            .install(&mut object, "incoming")
            .is_err()
    );
    assert!(matches!(
        object.program("incoming").unwrap().fd(),
        Err(ProgramError::Unloaded)
    ));

    let links = attach(&mut object, index, group)?;
    assert!(xdp.attach(object.program("device").unwrap()).is_err());
    drop(object);

    for _ in 0..32 {
        exchange(&receiver)?;
    }
    for slot in 1..=6 {
        assert_eq!(counter(&counts, slot)?, 32, "attached slot {slot}");
    }
    drop(links);
    exchange(&receiver)?;
    for slot in 1..=6 {
        assert_eq!(counter(&counts, slot)?, 32, "detached slot {slot}");
    }
    writeln!(
        io::stdout().lock(),
        "loopback XDP, TCX chain and cgroup links attached=32 after_detach=32"
    )?;
    Ok(())
}

fn attach(object: &mut Object, index: NonZeroU32, group: &File) -> Result<Vec<Link>> {
    let mut links = Vec::new();
    for (hook, name) in [
        (Hook::Xdp(index, XdpMode::Generic), "device"),
        (Hook::Tcx(index), "incoming"),
        (Hook::Tcx(index), "downstream"),
        (Hook::Tcx(index), "outgoing"),
        (Hook::Cgroup(group.as_fd()), "group_in"),
        (Hook::Cgroup(group.as_fd()), "group_out"),
    ] {
        let link = hook
            .install(object, name)
            .map_err(|e| format!("attaching {name}: {e}"))?;
        assert_ne!(link.program_id()?, 0);
        links.push(link);
    }
    Ok(links)
}

fn benchmark(plan: &Prepared<'_>, index: NonZeroU32, group: &File) -> Result<()> {
    const WARMUP: u64 = 128;
    const PACKETS: u64 = 10_000;

    // Use a fresh object and the same port for both halves. Alternate the
    // order on every pair to reduce bias from a warming machine.
    let local = SocketAddr::from((Ipv4Addr::LOCALHOST, 12_345));
    let sender = UdpSocket::bind(IPV4)?;
    for pair in 0..11 {
        for enabled in [pair % 2 == 1, pair % 2 == 0] {
            let mut object = plan.load()?;
            let counts: PerCpuCounters = take(&mut object, "PACKETS")?;
            let (receiver, _links) = if enabled {
                (
                    UdpFilter(local).install(&mut object, "receive")?,
                    attach(&mut object, index, group)?,
                )
            } else {
                (UdpSocket::bind(local)?, Vec::new())
            };
            receiver.set_read_timeout(Some(Duration::from_secs(1)))?;
            let run = |count| -> Result<()> {
                let mut bytes = [0; 64];
                for _ in 0..count {
                    assert_eq!(sender.send_to(PAYLOAD, local)?, PAYLOAD.len());
                    let n = receiver.recv(&mut bytes)?;
                    assert_eq!(&bytes[..n], PAYLOAD);
                }
                Ok(())
            };
            run(WARMUP)?;
            let start = Instant::now();
            run(PACKETS)?;
            let elapsed = start.elapsed().as_nanos();
            let expected = if enabled { PACKETS + WARMUP } else { 0 };
            for slot in 0..7 {
                assert_eq!(counter(&counts, slot)?, expected, "slot {slot}");
            }
            writeln!(
                io::stdout().lock(),
                "packets={PACKETS} attached={} each={expected} loop_ns={elapsed}",
                u8::from(enabled)
            )?;
        }
    }
    Ok(())
}

/// Mount cgroup v2 unless an earlier test did.
pub(super) fn cgroups() -> Result<()> {
    if Path::new("/sys/fs/cgroup/cgroup.procs").try_exists()? {
        return Ok(());
    }
    mount(c"cgroup2", c"/sys/fs/cgroup")
}

pub(super) fn run() -> Result<()> {
    let index = enable(c"lo")?;
    cgroups()?;
    let path = Path::new("/sys/fs/cgroup/observer");
    fs::create_dir(path)?;
    fs::write(path.join("cgroup.procs"), b"0")?;
    let group = File::open(path)?;
    let bytes = fs::read("/packets.o")?;
    let plan = Image::parse(&bytes)?.bind(&Globals::default())?;
    let timed = std::env::var_os("RSL_EBPF_BENCH").is_some();

    // Restrict a short-lived worker. Leave the packet workload's
    // scheduling and the guest init thread's affinity untouched.
    std::thread::scope(|scope| {
        scope
            .spawn(|| cpu_samples(&plan, timed).map_err(|e| e.to_string()))
            .join()
            .unwrap()
    })?;
    if timed {
        part("packets: benchmark", || benchmark(&plan, index, &group))?;
    } else {
        part("packets: run_frames", || run_frames(&plan))?;
        part("packets: sockets", || sockets(&plan))?;
        part("packets: links", || links(&plan, index, &group))?;
    }
    fs::write("/sys/fs/cgroup/cgroup.procs", b"0")?;
    fs::remove_dir(path)?;
    Ok(())
}
