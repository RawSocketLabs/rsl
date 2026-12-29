//! Run programs in a network card. The card is `netdevsim`, a driver of Linux
//! that takes programs and maps as a real card does but never runs them.

use std::fs;
use std::io::{self, Write};
use std::net::{Ipv4Addr, UdpSocket};
use std::num::NonZeroU32;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::thread;

use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Image, Prepared};
use rsl_ebpf::inspect::Namespace;
use rsl_ebpf::loader::{Array, HashMap, Object, Update};
use rsl_ebpf::program::{Hook, ProgramError, Traffic, XdpMode};

use super::netlink::modules;
use super::{Result, mount, packets, part};

/// Files of the simulated card and of its only port.
const CARD: &str = "/sys/kernel/debug/netdevsim/netdevsim7";

/// Where a map of the card is pinned.
const PIN: &str = "/sys/fs/bpf/card";

/// The loopback interface, which has no hardware.
const LOOPBACK: NonZeroU32 = NonZeroU32::MIN;

pub(super) fn run() -> Result<()> {
    if !modules(&["netdevsim"], "programs in a network card")? {
        return Ok(());
    }
    mount(c"debugfs", c"/sys/kernel/debug")?;
    fs::write("/sys/bus/netdevsim/new_device", "7 1")?;
    let name = fs::read_dir("/sys/bus/netdevsim/devices/netdevsim7/net")?
        .next()
        .ok_or("the card has no interface")??
        .file_name()
        .into_string()
        .map_err(|_| "strange name")?;
    let card = packets::enable(&std::ffi::CString::new(name.as_str())?)?;

    let bytes = fs::read("/offload.o")?;
    let image = Image::parse(&bytes)?;
    let mut plan = image.bind(&Globals::default())?;
    part("offload: refused", || refused(&mut plan, card))?;
    plan.map_hardware("TOTAL", card)?;
    plan.map_hardware("QUEUES", card)?;
    part("offload: pinned", || pinned(&mut plan, card))?;

    let mut object = plan.load()?;
    part("offload: maps", || maps(&object, card))?;
    part("offload: receive", || receive(&mut object, card))?;
    if modules(&["sch_ingress", "cls_bpf"], "classifiers in a network card")? {
        part("offload: classify", || classify(&mut object, card, &name))?;
    }
    part("offload: gone", || gone(&object))
}

/// The program that a port runs, or zero.
fn active() -> Result<u32> {
    let id = fs::read_to_string(format!("{CARD}/ports/0/bpf_offloaded_id"))?;
    Ok(id.trim().parse()?)
}

fn own_namespace() -> Result<Namespace> {
    let file = fs::metadata("/proc/self/ns/net")?;
    Ok(Namespace {
        device: file.dev(),
        inode: file.ino(),
    })
}

/// What cannot go into hardware, for RSL, for Linux and for the card.
fn refused(plan: &mut Prepared<'_>, card: NonZeroU32) -> Result<()> {
    assert!(plan.map_hardware("ABSENT", card).is_err());

    // Loopback has no driver for this.
    plan.map_hardware("TOTAL", LOOPBACK)?;
    assert!(plan.load().is_err());
    plan.map_hardware("TOTAL", card)?;

    // The card has room for two entries.
    plan.map_max_entries("TOTAL", 3)?;
    assert!(plan.load().is_err());
    plan.map_max_entries("TOTAL", 2)?;

    let mut object = plan.load()?;
    let mut load = |name: &str, interface| {
        let program = object.program_mut(name).expect("in this object");
        program.load_on_hardware(interface)
    };
    assert!(matches!(load("act", card), Err(ProgramError::Mismatch)));
    assert!(load("receive", LOOPBACK).is_err());

    // The map `QUEUES` is still one of the host here.
    for name in ["misplaced", "receive"] {
        let error = load(name, card).expect_err("a map of the host");
        assert!(
            error.to_string().contains("offload device mismatch"),
            "{error}"
        );
    }

    // The other way round, the host cannot use a map of the card.
    let receive = object.program_mut("receive").ok_or("missing program")?;
    let error = receive.load().expect_err("a map of the card");
    assert!(
        error.to_string().contains("offload device mismatch"),
        "{error}"
    );
    writeln!(io::stdout(), "refused in a network card")?;
    Ok(())
}

/// A pinned map is only reused for the same card.
fn pinned(plan: &mut Prepared<'_>, card: NonZeroU32) -> Result<()> {
    plan.map_pin_path("TOTAL", PIN)?;
    let first = plan.load()?;
    let again = plan.load()?;
    let id = |object: &Object| -> Result<u32> {
        Ok(object.map("TOTAL").ok_or("missing map")?.info()?.id)
    };
    assert_eq!(id(&first)?, id(&again)?);

    let bytes = fs::read("/offload.o")?;
    let image = Image::parse(&bytes)?;
    let mut host = image.bind(&Globals::default())?;
    host.map_pin_path("TOTAL", PIN)?;
    let error = host.load().err().ok_or("a map of the card")?.to_string();
    assert!(error.contains("same interface"), "{error}");
    host.map_hardware("TOTAL", card)?;
    assert_eq!(id(&host.load()?)?, id(&first)?);

    // The same number in another namespace is another interface.
    thread::scope(|scope| {
        let elsewhere = scope.spawn(|| {
            // SAFETY: This changes only the network namespace of this thread.
            assert_eq!(unsafe { libc::unshare(libc::CLONE_NEWNET) }, 0);
            host.load().err().map(|error| error.to_string())
        });
        let error = elsewhere.join().expect("no panic");
        let error = error.expect("the card of another namespace");
        assert!(error.contains("same interface"), "{error}");
    });
    fs::remove_file(PIN)?;
    writeln!(io::stdout(), "a pinned map of a network card")?;
    Ok(())
}

/// The host reads and writes the maps of the card, and learns where they are.
fn maps(object: &Object, card: NonZeroU32) -> Result<()> {
    let map = |name| object.map(name).cloned().ok_or("missing map");
    for name in ["TOTAL", "QUEUES"] {
        let info = map(name)?.info()?;
        assert_eq!(info.interface, Some(card));
        assert_eq!(info.namespace, Some(own_namespace()?));
        assert_eq!(info.types, None);
    }
    let info = map("HOST")?.info()?;
    assert_eq!((info.interface, info.namespace), (None, None));

    let total = Array::<u64>::try_from(map("TOTAL")?)?;
    total.set(1, &5)?;
    assert_eq!((total.get(0)?, total.get(1)?), (0, 5));
    let queues = HashMap::<u32, u64>::try_from(map("QUEUES")?)?;
    queues.update(&3, &30, Update::Any)?;
    queues.update(&4, &40, Update::Any)?;
    assert!(queues.update(&5, &50, Update::Any).is_err());
    assert_eq!(queues.get(&3)?, 30);
    assert_eq!(queues.next_key(None)?, Some(3));
    assert_eq!(queues.next_key(Some(&3))?, Some(4));
    assert_eq!(queues.next_key(Some(&4))?, None);
    let error = queues.entries().next().ok_or("no answer")?;
    let error = error.expect_err("one system call for many entries");
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    let error = queues.take(&3).expect_err("two operations in one");
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    queues.delete(&3)?;
    assert!(queues.get(&3).is_err());
    writeln!(io::stdout(), "maps of a network card")?;
    Ok(())
}

/// One program in the card and another in its driver, at the same time.
fn receive(object: &mut Object, card: NonZeroU32) -> Result<()> {
    let hook = Hook::Xdp(card, XdpMode::Hardware);
    let link = hook.install(object, "receive")?;
    let info = object.program("receive").ok_or("missing")?.fd()?.info()?;
    assert_eq!((info.interface, active()?), (Some(card), info.id));
    assert_eq!(info.namespace, Some(own_namespace()?));

    // Only the hook that it was loaded for takes it.
    let program = object.program("receive").ok_or("missing")?;
    let driver = Hook::Xdp(card, XdpMode::Driver);
    assert!(driver.attach(program).is_err());

    let second = driver.install(object, "after")?;
    let host = object.program("after").ok_or("missing")?.fd()?.info()?;
    assert_eq!((host.interface, host.namespace), (None, None));
    assert_eq!(active()?, info.id);
    drop(second);
    assert_eq!(active()?, info.id);
    drop(link);
    assert_eq!(active()?, 0);
    writeln!(io::stdout(), "XDP in a network card and in its driver")?;
    Ok(())
}

/// The card can run a classifier once `hw-tc-offload` is on.
fn classify(object: &mut Object, card: NonZeroU32, name: &str) -> Result<()> {
    let program = object.program_mut("classify").ok_or("missing")?;
    program.load_on_hardware(card)?;
    let fd = program.fd()?;
    assert!(Traffic::ingress(card).attach(fd).is_err());
    offload_traffic(name)?;
    assert!(Traffic::egress(card).attach(fd).is_err());
    assert!(Traffic::ingress(LOOPBACK).attach(fd).is_err());
    assert_eq!(active()?, 0);

    let link = Traffic::ingress(card).attach(fd)?;
    assert_eq!(active()?, fd.info()?.id);
    link.detach()?;
    assert_eq!(active()?, 0);
    writeln!(io::stdout(), "classifier in a network card")?;
    Ok(())
}

/// Without the card, Linux no longer knows its programs and maps.
fn gone(object: &Object) -> Result<()> {
    fs::write("/sys/bus/netdevsim/del_device", "7")?;
    let program = object.program("receive").ok_or("missing")?.fd()?;
    let map = object.map("TOTAL").ok_or("missing map")?;
    let total = Array::<u64>::try_from(map.clone())?;
    for error in [
        program.info().err(),
        map.info().err(),
        total.get(0).err(),
        total.set(0, &1).err(),
    ] {
        let error = error.ok_or("the card is gone")?;
        assert_eq!(error.raw_os_error(), Some(libc::ENODEV));
    }
    writeln!(io::stdout(), "programs and maps of a removed network card")?;
    Ok(())
}

/// What `ethtool -K <name> hw-tc-offload on` does.
fn offload_traffic(name: &str) -> Result<()> {
    const GET_STRINGS: u32 = 0x1b;
    const SET_FEATURES: u32 = 0x3b;
    const FEATURES: u32 = 4;
    const NAME: usize = 32;

    // A header of three words, then the names.
    let mut names = vec![0u32; 3 + 256 * NAME / 4];
    names[..2].copy_from_slice(&[GET_STRINGS, FEATURES]);
    ethtool(name, &mut names)?;
    let count = names[2] as usize;
    let bytes: Vec<u8> = names[3..].iter().flat_map(|n| n.to_ne_bytes()).collect();
    let bit = bytes
        .chunks(NAME)
        .take(count)
        .position(|text| text.starts_with(b"hw-tc-offload\0"))
        .ok_or("no such feature")?;

    // Each block has a word of valid bits and one of their values.
    let blocks = count.div_ceil(32);
    let mut change = vec![0; 2 + 2 * blocks];
    change[..2].copy_from_slice(&[SET_FEATURES, u32::try_from(blocks)?]);
    change[2 + bit / 32 * 2..][..2].fill(1 << (bit % 32));
    ethtool(name, &mut change)
}

/// Send a command to a network card, which can answer in the same buffer.
fn ethtool(name: &str, command: &mut [u32]) -> Result<()> {
    const SIOCETHTOOL: u16 = 0x8946;
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    let mut request = packets::request(&std::ffi::CString::new(name)?)?;
    request.ifr_ifru.ifru_data = command.as_mut_ptr().cast();

    // SAFETY: The request names a live buffer. It has room for 256 names, more
    // than this kernel has, or for exactly the blocks that it counts.
    if unsafe { libc::ioctl(socket.as_raw_fd(), SIOCETHTOOL.into(), &raw mut request) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}
