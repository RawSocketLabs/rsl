//! Compare what the iterators of the object `walks` list with other sources,
//! load it with few permissions, and cross into another network namespace.

use std::collections::BTreeSet;
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::mem;
use std::net::{Ipv4Addr, Ipv6Addr, TcpStream, UdpSocket};
use std::num::NonZeroU32;
use std::ops::{BitOr, Shl};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::inspect;
use rsl_ebpf::loader::{Descriptors, HashMap, MapData, PerCpuHashMap, Storage, Update};
use rsl_ebpf::program::{AttachOptions, CgroupOrder, Hook, Link, ProgramError, Walk};

use super::helpers::App;
use super::netlink::{Pair, modules, pair};
use super::network::{attribute, connection, routing, send};
use super::packets::{PAYLOAD, cgroups, enable};
use super::resources::shared;
use super::{Result, alone, group_id, page_size, part};

/// What the walks over the maps begin with.
const NUMBERS: [(u32, u64); 3] = [(1, 10), (2, 20), (3, 30)];

pub(super) fn run() -> Result<()> {
    enable(c"lo")?;
    cgroups()?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let bytes = fs::read("/walks.o")?;
    let image = Image::parse(&bytes)?;
    let mut app = App::load("walks", &image.bind_for(&Globals::default(), &btf)?)?;
    part("walks: objects", || objects(&mut app, &btf))?;
    part("walks: elements", || elements(&mut app, &btf))?;
    part("walks: sockets", || sockets(&mut app, &btf))?;
    part("walks: groups", || groups(&mut app, &btf))?;
    part("walks: areas", || areas(&mut app, &btf))?;
    part("walks: buffers", || buffers(&mut app, &btf))?;
    part("walks: lists", || lists(&mut app, &btf))?;
    drop(app);

    // Permissions belong to a thread, and so does the network namespace.
    thread::scope(|scope| {
        let few = scope.spawn(|| few(&image, &btf).map_err(|error| error.to_string()));
        few.join().map_err(|_| "the thread panicked")?
    })?;
    if modules(&["veth"], "a packet into another namespace")? {
        part("walks: crossing", || crossing(&image, &btf))?;
    }
    writeln!(io::stdout(), "the other iterators work")?;
    Ok(())
}

/// Open an iterator and read everything, as groups of numbers.
fn walk<const N: usize>(
    app: &mut App,
    btf: &Btf<'_>,
    [kind, name]: [&str; 2],
    part: Option<Walk<'_>>,
) -> Result<Vec<[u64; N]>> {
    let options = part.map_or(AttachOptions::new(), |part| AttachOptions::new().walk(part));
    let hook = Hook::Iterator(kind, btf);
    let program = app.object.program_mut(name).ok_or("missing program")?;
    if program.fd().is_err() {
        Hook::Iterator(kind, btf)
            .load(program)
            .map_err(|error| format!("loading {name}: {error}"))?;
    }
    let link = hook
        .attach_with(program, &options)
        .map_err(|error| format!("attaching {name}: {error}"))?;
    Ok(read(&link)?)
}

fn read<const N: usize>(link: &Link) -> io::Result<Vec<[u64; N]>> {
    let mut bytes = Vec::new();
    link.read()?.read_to_end(&mut bytes)?;
    Ok(numbers(&bytes))
}

fn numbers<const N: usize>(bytes: &[u8]) -> Vec<[u64; N]> {
    assert_eq!(bytes.len() % (8 * N), 0);
    bytes
        .chunks_exact(8 * N)
        .map(|group| {
            std::array::from_fn(|at| {
                let word = &group[8 * at..8 * at + 8];
                u64::from_ne_bytes(word.try_into().expect("eight bytes"))
            })
        })
        .collect()
}

fn said(text: &str) -> io::Result<()> {
    writeln!(io::stdout(), "{text}")
}

/// Maps, programs and links, compared with the IDs that Linux hands out.
fn objects(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let flat = |list: Vec<[u64; 1]>| list.into_iter().flatten().collect::<BTreeSet<_>>();
    let listed = flat(walk(app, btf, ["bpf_map", "tables"], None)?);
    let known = inspect::maps()
        .map(|map| Ok(map?.id().into()))
        .collect::<io::Result<BTreeSet<u64>>>()?;
    assert_eq!(listed, known);

    let listed = flat(walk(app, btf, ["bpf_prog", "programs"], None)?);
    let known = inspect::programs()
        .map(|program| Ok(program?.info()?.id.into()))
        .collect::<io::Result<BTreeSet<u64>>>()?;
    assert_eq!(listed, known);

    // The walk itself is one of them.
    let link = app.install(Hook::Iterator("bpf_link", btf), "links")?;
    let listed = flat(read(&link)?);
    let known = inspect::links()
        .map(|link| Ok(link?.info()?.id.into()))
        .collect::<io::Result<BTreeSet<u64>>>()?;
    assert!(listed.contains(&link.info()?.id.into()));
    assert_eq!(listed, known);
    Ok(said("iterators list maps, programs and links")?)
}

fn map(app: &App, name: &'static str) -> Result<MapData> {
    Ok(app.object.map(name).ok_or(name)?.clone())
}

/// Read elements, change them in place, and refuse a program that reads more.
fn elements(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let data = map(app, "NUMBERS")?;
    let numbers: HashMap<u32, u64> = data.clone().try_into()?;
    for (key, value) in NUMBERS {
        numbers.update(&key, &value, Update::Any)?;
    }
    let part = Some(Walk::Map(data.as_fd()));
    let mut listed = walk(app, btf, ["bpf_map_elem", "elements"], part)?;
    listed.sort_unstable();
    assert_eq!(listed, NUMBERS.map(|(key, value)| [key.into(), value]));
    for (key, value) in NUMBERS {
        assert_eq!(numbers.get(&key)?, value * 2);
    }

    let hook = Hook::Iterator("bpf_map_elem", btf);
    let options = AttachOptions::new().walk(Walk::Map(data.as_fd()));
    let refused = hook.install_with(&mut app.object, "beyond", &options);
    let Err(ProgramError::Io(error)) = refused else {
        return Err(format!("a program read beyond the values: {refused:?}").into());
    };
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");

    if alone()? {
        writeln!(
            io::stdout(),
            "not tested with one CPU: values of all of them"
        )?;
        return Ok(());
    }
    let data = map(app, "SHARES")?;
    let shares: PerCpuHashMap<u32, u64> = data.clone().try_into()?;
    let values: Vec<u64> = (5..).take(shares.cpus().len()).collect();
    shares.update(&0, &values, Update::Any)?;
    let part = Some(Walk::Map(data.as_fd()));
    let listed: Vec<[u64; 2]> = walk(app, btf, ["bpf_map_elem", "shares"], part)?;
    assert_eq!(listed, [[5, 6]]);
    Ok(said("iterators read and change the elements of maps")?)
}

/// Values of sockets, and sockets in a map.
fn sockets(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let ends = [
        UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?,
        UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?,
    ];
    let data = map(app, "OWNED")?;
    let values: Storage<u64> = data.clone().try_into()?;
    let mut expected = Vec::new();
    for (end, value) in ends.iter().zip([7, 8]) {
        values.set(end, &value, Update::Any)?;
        expected.push([end.local_addr()?.port().into(), value]);
    }
    expected.sort_unstable();
    let part = Some(Walk::Map(data.as_fd()));
    let mut listed = walk(app, btf, ["bpf_sk_storage_map", "owned"], part)?;
    listed.sort_unstable();
    assert_eq!(listed, expected);
    assert_eq!((values.get(&ends[0])?, values.get(&ends[1])?), (8, 9));

    let data = map(app, "ENDS")?;
    let entries: Descriptors<u32> = data.clone().try_into()?;
    let (client, server) = connection()?;
    entries.insert(&1, &client, Update::Any)?;
    entries.insert(&3, &server, Update::Any)?;
    let part = Some(Walk::Map(data.as_fd()));
    let listed = walk(app, btf, ["sockmap", "ends"], part)?;
    let number = |end: &TcpStream| end.local_addr().map(|address| address.port().into());
    assert_eq!(listed, [[1, number(&client)?], [3, number(&server)?]]);

    // Linux gives our socket a number when we bind it.
    let (_socket, own) = netlink()?;
    let mut ids: Vec<u64> = walk(app, btf, ["netlink", "sockets"], None)?
        .into_iter()
        .map(|[port]: [u64; 1]| port)
        .collect();
    let mut known = column("/proc/net/netlink", 1, 2, 10)?;
    ids.sort_unstable();
    known.sort_unstable();
    assert_eq!(ids, known);
    assert!(ids.contains(&own.into()));
    Ok(said("iterators list sockets and their values")?)
}

/// A netlink socket and its number.
fn netlink() -> io::Result<(OwnedFd, u32)> {
    // SAFETY: The address is live for both calls, which get its size.
    unsafe {
        let socket = libc::socket(libc::AF_NETLINK, libc::SOCK_RAW, libc::NETLINK_ROUTE);
        if socket < 0 {
            return Err(io::Error::last_os_error());
        }
        let socket = OwnedFd::from_raw_fd(socket);
        let mut address: libc::sockaddr_nl = mem::zeroed();
        address.nl_family = libc::sa_family_t::try_from(libc::AF_NETLINK).expect("a small number");
        let mut size = libc::socklen_t::try_from(size_of_val(&address)).expect("a small size");
        let own = (&raw mut address).cast();
        if libc::bind(socket.as_raw_fd(), own, size) != 0
            || libc::getsockname(socket.as_raw_fd(), own, &raw mut size) != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok((socket, address.nl_pid))
    }
}

/// One column of numbers in a table, below its titles.
fn column(path: &str, titles: usize, index: usize, base: u32) -> Result<Vec<u64>> {
    fs::read_to_string(path)?
        .lines()
        .skip(titles)
        .map(|line| {
            let word = line.split_whitespace().nth(index).ok_or("a short line")?;
            Ok(u64::from_str_radix(word, base)?)
        })
        .collect()
}

/// Every order of a walk over a tree of groups.
fn groups(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let top = Path::new("/sys/fs/cgroup/walked");
    let paths = [top.to_path_buf(), top.join("inner"), top.join("inner/leaf")];
    for path in &paths {
        fs::create_dir(path)?;
    }
    let id = |path: &Path| group_id(&File::open(path)?);
    let [first, second, third] = [id(&paths[0])?, id(&paths[1])?, id(&paths[2])?];
    let root = id(Path::new("/sys/fs/cgroup"))?;
    let open = File::open(top)?;
    let leaf = File::open(&paths[2])?;
    let children = btf
        .unique_enum("bpf_cgroup_iter_order")?
        .value("BPF_CGROUP_ITER_CHILDREN")
        .is_ok();
    for (from, order, expected) in [
        (&open, CgroupOrder::Itself, vec![first]),
        (&open, CgroupOrder::ParentsFirst, vec![first, second, third]),
        (
            &open,
            CgroupOrder::ChildrenFirst,
            vec![third, second, first],
        ),
        (
            &leaf,
            CgroupOrder::Ancestors,
            vec![third, second, first, root],
        ),
        (&open, CgroupOrder::Children, vec![second]),
    ] {
        if order == CgroupOrder::Children && !children {
            said("not tested on this kernel: a walk over the children of a cgroup")?;
            continue;
        }
        let part = Some(Walk::Cgroup(from.as_fd(), order));
        let listed = walk(app, btf, ["cgroup", "groups"], part)?;
        let listed: Vec<u64> = listed.into_iter().map(|[id]: [u64; 1]| id).collect();
        assert_eq!(listed, expected, "{order:?}");
    }
    for path in paths.iter().rev() {
        fs::remove_dir(path)?;
    }
    Ok(said("an iterator walks over cgroups in every order")?)
}

/// The memory of this process, named by a thread, by the process and by a
/// descriptor.
fn areas(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let own = NonZeroU32::new(std::process::id()).ok_or("no ID")?;

    // SAFETY: The call takes only numbers.
    let process = unsafe {
        let fd = libc::syscall(libc::SYS_pidfd_open, own.get(), 0);
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        OwnedFd::from_raw_fd(i32::try_from(fd)?)
    };
    // One call has to read all areas of one thread: Linux repeats the last
    // ones forever when a call stopped before the end.
    let options = AttachOptions::new().walk(Walk::Thread(own));
    let link = Hook::Iterator("task_vma", btf).install_with(&mut app.object, "areas", &options)?;
    let mut bytes = vec![0; 1 << 15];
    let count = link.read()?.read(&mut bytes)?;
    drop(link);

    // The other walks end by themselves.
    let mut walks = vec![numbers::<2>(&bytes[..count])];
    for part in [Walk::Process(own), Walk::ProcessFd(process.as_fd())] {
        walks.push(walk(app, btf, ["task_vma", "areas"], Some(part))?);
    }
    for listed in walks {
        assert!(listed.is_sorted() && listed.len() > 3, "{listed:x?}");

        // The page of a static variable belongs to one area that is still there.
        let address = (&raw const NUMBERS_HOME).expose_provenance() as u64;
        let has = |[start, end]: &[u64; 2]| (*start..*end).contains(&address);
        assert_eq!(listed.iter().filter(|area| has(area)).count(), 1);
        let (start, end) = {
            let area = listed.iter().find(|area| has(area)).ok_or("no area")?;
            (area[0], area[1])
        };
        let maps = fs::read_to_string("/proc/self/maps")?;
        let text = format!("{start:08x}-{end:08x} ");
        assert!(maps.lines().any(|line| line.starts_with(&text)), "{text}");
    }
    Ok(said("an iterator lists the memory of a process")?)
}

/// A place in this program's memory.
static NUMBERS_HOME: u64 = 1;

fn buffers(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    if btf.unique_struct("bpf_iter__dmabuf").is_err() {
        return Ok(said(
            "not tested on this kernel: an iterator over shared buffers",
        )?);
    }
    let before: Vec<[u64; 1]> = walk(app, btf, ["dmabuf", "buffers"], None)?;
    let page = page_size();
    let _small = shared(page)?;
    let _large = shared(12 * page)?;
    let mut after = walk(app, btf, ["dmabuf", "buffers"], None)?;
    after.retain(|size| !before.contains(size));
    after.sort_unstable();
    assert_eq!(after, [[page], [12 * page]]);
    Ok(said("an iterator lists shared buffers")?)
}

/// Lists that Linux also shows as text.
fn lists(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let mut listed: Vec<[u64; 2]> = walk(app, btf, ["ipv6_route", "routes"], None)?;
    let prefixes = column("/proc/net/ipv6_route", 0, 1, 16)?;
    let metrics = column("/proc/net/ipv6_route", 0, 5, 16)?;
    let mut known: Vec<_> = prefixes
        .into_iter()
        .zip(metrics)
        .map(|(prefix, metric)| [prefix, metric])
        .collect();
    known.sort_unstable();
    listed.sort_unstable();
    assert_eq!(listed, known);
    assert!(known.iter().any(|[prefix, _]| *prefix == 128));

    let mut listed: Vec<u64> = walk(app, btf, ["kmem_cache", "caches"], None)?
        .into_iter()
        .map(|[size]: [u64; 1]| size)
        .collect();
    let mut known = column("/proc/slabinfo", 2, 3, 10)?;
    listed.sort_unstable();
    known.sort_unstable();
    assert_eq!(listed, known);
    assert!(known.len() > 20);

    fs::write("/proc/sys/kernel/kptr_restrict", "0")?;
    let listed: Vec<[u64; 1]> = walk(app, btf, ["ksym", "symbols"], None)?;
    let text = fs::read_to_string("/proc/kallsyms")?;
    let first = text
        .lines()
        .take(100)
        .map(|line| {
            Ok([u64::from_str_radix(
                line.split(' ').next().unwrap_or(""),
                16,
            )?])
        })
        .collect::<Result<Vec<_>>>()?;
    assert_eq!(listed[..100], first);
    assert!(listed.len() > 10_000);
    Ok(said("iterators list routes, caches and symbols")?)
}

/// Keep three permissions, and do what they allow.
fn few(image: &Image<'_>, btf: &Btf<'_>) -> Result<()> {
    const NET_ADMIN: u32 = 12;
    const PERFMON: u32 = 38;
    const BPF: u32 = 39;
    keep(&[NET_ADMIN, PERFMON, BPF])?;

    // `CAP_SYS_ADMIN` is gone.
    let refused = inspect::maps().next().ok_or("no answer")?;
    let refused = refused.map(drop).map_err(|error| error.kind());
    assert_eq!(refused, Err(io::ErrorKind::PermissionDenied));

    let mut app = App::load("walks", &image.bind_for(&Globals::default(), btf)?)?;
    elements(&mut app, btf)?;
    sockets(&mut app, btf)?;
    let lo = enable(c"lo")?;
    let link = app.install(Hook::Tcx(lo), "arrived")?;
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.send_to(PAYLOAD, socket.local_addr()?)?;
    ran(&app, 3)?;
    drop(link);
    Ok(said("loading works without CAP_SYS_ADMIN")?)
}

/// Give up all permissions of this thread but these.
fn keep(permissions: &[u32]) -> io::Result<()> {
    /// `struct __user_cap_header_struct`.
    #[repr(C)]
    struct Header {
        version: u32,
        thread: i32,
    }

    /// `struct __user_cap_data_struct`.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Data {
        effective: u32,
        permitted: u32,
        inheritable: u32,
    }

    /// `_LINUX_CAPABILITY_VERSION_3`, with two words for each set.
    const VERSION: u32 = 0x2008_0522;

    let header = Header {
        version: VERSION,
        thread: 0,
    };
    let mut data = [Data::default(); 2];
    for permission in permissions {
        let word = &mut data[(permission / 32) as usize];
        word.effective = word.effective.bitor(1u32.shl(permission % 32));
        word.permitted = word.effective;
    }

    // SAFETY: Linux reads the live header and both words of each set, and
    // changes only this thread.
    let status = unsafe { libc::syscall(libc::SYS_capset, &raw const header, data.as_ptr()) };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Wait until a program ran.
fn ran(app: &App, slot: u32) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(5);
    while app.notes.count(slot)? == 0 {
        if Instant::now() > end {
            return Err(format!("no packet reached the program with slot {slot}").into());
        }
        thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

/// Hand a packet that arrives here to an interface in another namespace.
fn crossing(image: &Image<'_>, btf: &Btf<'_>) -> Result<()> {
    /// `RTM_NEWLINK` and `IFLA_NET_NS_FD`.
    const CHANGE: u16 = 16;
    const NAMESPACE: u16 = 28;

    let entry = pair(
        "rslentry",
        Ipv4Addr::new(10, 78, 0, 1),
        Ipv6Addr::new(0xfd00, 0x78, 0, 0, 0, 0, 0, 1),
    )?;
    let Pair { here, there, .. } = pair(
        "rslcross",
        Ipv4Addr::new(10, 79, 0, 1),
        Ipv6Addr::new(0xfd00, 0x79, 0, 0, 0, 0, 0, 1),
    )?;
    let mut globals = Globals::default();
    globals.set("NEAR", here.get())?;
    let mut app = App::load("walks", &image.bind_for(&globals, btf)?)?;
    let mut other = |home: &File| -> Result<()> {
        // SAFETY: This changes only the network namespace of this thread.
        if unsafe { libc::unshare(libc::CLONE_NEWNET) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        let away = File::open("/proc/thread-self/ns/net")?;

        // Go back to move the interface, and follow it.
        enter(home)?;
        let mut body = [0, there.get(), 0, 0].map(u32::to_ne_bytes).concat();
        body.extend(attribute(NAMESPACE, &away.as_raw_fd().to_ne_bytes()));
        routing(CHANGE, 0, &body)?;
        enter(&away)?;
        let name = fs::read_dir("/proc/sys/net/ipv4/conf")?
            .map(|entry| Ok(entry?.file_name().into_string().unwrap_or_default()))
            .collect::<io::Result<Vec<_>>>()?;
        let name = name
            .into_iter()
            .find(|name| name.starts_with("veth"))
            .ok_or("the interface did not arrive")?;
        let arrival = enable(&CString::new(name)?)?;
        let _arrived = app.install(Hook::Tcx(arrival), "arrived")?;

        enter(home)?;
        enable(c"rslcross")?;
        let _across = app.install(Hook::Tcx(entry.here), "across")?;
        send(entry.there)?;
        ran(&app, 2)?;
        ran(&app, 3)
    };
    let home = File::open("/proc/thread-self/ns/net")?;
    let result = other(&home);
    enter(&home)?;
    result?;
    Ok(said("a packet went into another network namespace")?)
}

fn enter(namespace: &File) -> io::Result<()> {
    // SAFETY: This changes only the network namespace of this thread.
    if unsafe { libc::setns(namespace.as_raw_fd(), libc::CLONE_NEWNET) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
