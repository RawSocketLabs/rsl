//! Fill maps of every kind for the programs of the object `maps`, run the
//! programs, and check what they left behind.

use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

use rsl_ebpf::Plain;
use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{
    Array, BloomFilter, CpuMap, Descriptors, DeviceMap, Error, HashMap, PerCpuArray, PerCpuHashMap,
    PerfArray, ProgramTable, Queue, Storage, Update, take,
};
use rsl_ebpf::maps::Layout;
use rsl_ebpf::maps::Prefix;
use rsl_ebpf::program::{Counter, Hook, Link, XdpMode};
use rsl_ebpf::uapi::MapType;

use super::batches;
use super::helpers::{App, member};
use super::network::{check, create, enable_pair, send, shared};
use super::packets::{cgroups, enable, pin_thread, synthetic};
use super::{Result, alone, group_id, page_size, part, present};

const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;

#[derive(Clone, Copy, Debug, PartialEq, Plain)]
#[repr(C)]
struct Pair {
    left: u32,
    right: u32,
}

const fn pair(left: u32, right: u32) -> Pair {
    Pair { left, right }
}

/// Run a program for a raw tracepoint, which every processor can.
fn observe(app: &mut App, name: &str, slot: u32) -> Result<()> {
    let program = app.object.program_mut(name).ok_or("missing program")?;
    program
        .load()
        .map_err(|error| format!("loading {name}: {error}"))?;
    program.fd()?.run(&mut [])?;
    app.passed(name, slot, 1)
}

pub(super) fn run() -> Result<()> {
    let loopback = enable(c"lo")?;
    cgroups()?;
    let mut app = placed()?;
    pin_thread(0)?;
    part("maps: hashes", || hashes(&mut app))?;
    part("maps: arrays", || arrays(&mut app))?;
    part("maps: lines", || lines(&mut app))?;
    part("maps: rings", || rings(&mut app))?;
    part("maps: perf", || perf(&mut app))?;
    part("maps: leaps", || leaps(&mut app))?;
    part("maps: nested", || nested(&mut app))?;
    part("maps: named", || named(&mut app))?;
    part("maps: storages", || storages(&mut app))?;
    part("maps: groups", || groups(&mut app, loopback))?;
    part("maps: streams", || streams(&mut app))?;
    part("maps: servers", || servers(&mut app))?;
    part("maps: targets", || targets(&mut app, loopback))?;
    part("maps: batches", batches::run)
}

/// Load the maps, one of them on a chosen NUMA node. The guest has one node.
fn placed() -> Result<App> {
    let bytes = fs::read("/maps.o")?;
    let mut plan = Image::parse(&bytes)?.bind(&Globals::default())?;
    plan.map_numa_node("HASH", 9)?;
    let Err(Error::Map { name, source }) = plan.load() else {
        return Err("Linux took a NUMA node that is not there".into());
    };
    assert_eq!((&*name, &*source.log), ("HASH", "Invalid numa_node."));
    writeln!(io::stdout(), "refused a map: {source}")?;
    assert!(plan.map_numa_node("HASH", u32::MAX).is_err());
    plan.map_numa_node("HASH", 0)?;
    let app = App::load("maps", &plan)?;
    let layout = app.object.map("HASH").ok_or("no HASH")?.spec().layout;
    assert_eq!(layout.flags & 4, 4, "BPF_F_NUMA_NODE");

    // Generated bindings compare the declaration, which has no node.
    let declared = Layout {
        flags: layout.flags & !4,
        ..layout
    };
    app.object.check_map("HASH", declared)?;
    let other = Layout {
        flags: declared.flags ^ 1,
        ..declared
    };
    assert!(app.object.check_map("HASH", other).is_err());
    Ok(app)
}

/// Add the entry that the program expects, and look at the ones it left.
fn keyed<K: Plain + PartialEq, V: Plain + PartialEq + std::fmt::Debug>(
    app: &mut App,
    name: &str,
    [first, host]: [K; 2],
    [eight, forty]: [V; 2],
) -> Result<impl FnOnce() -> Result<()> + use<K, V>> {
    let map: HashMap<K, V> = app.object.take_map(name).ok_or("missing map")?.try_into()?;
    map.update(&host, &forty, Update::Insert)?;
    let name = name.to_owned();
    Ok(move || {
        assert_eq!(map.get(&first)?, eight, "{name}");
        let mut keys = 0;
        let mut previous = None;
        while let Some(key) = map.next_key(previous.as_ref())? {
            keys += 1;
            previous = Some(key);
        }
        assert_eq!(keys, 2, "{name}");
        assert_eq!(map.take(&host)?, forty, "{name}");
        let missing = map.take(&host).map_err(|error| error.kind());
        assert_eq!(missing, Err(io::ErrorKind::NotFound), "{name}");
        map.delete(&first)?;
        Ok(())
    })
}

fn hashes(app: &mut App) -> Result<()> {
    let hash = keyed(app, "HASH", [pair(1, 2), pair(9, 9)], [8u64, 40])?;
    let lru = keyed(app, "LRU", [1u32, 9], [8u64, 40])?;
    let growing = keyed(app, "GROWING", [1u32, 9], [8u32, 40])?;
    observe(app, "hashes", 0)?;
    let split: PerCpuHashMap<u32, u64> = take(&mut app.object, "SPLIT")?;
    let recent: PerCpuHashMap<u32, u64> = take(&mut app.object, "LRU_SPLIT")?;
    let values = vec![40; split.cpus().len()];
    split.update(&9, &values, Update::Insert)?;
    recent.update(&9, &values, Update::Insert)?;
    observe(app, "per_cpu_hashes", 1)?;
    part("maps: visits", || observe(app, "visits", 36))?;
    hash()?;
    lru()?;
    growing()?;
    let one = alone()?;
    if !one {
        observe(app, "others", 37)?;
    }
    let seen = split.get(&1)?;
    assert_eq!(seen, [8, 70][..seen.len()]);
    assert_eq!(recent.get(&1)?.iter().sum::<u64>(), 8);
    split.delete(&1)?;
    assert_eq!(split.next_key(None)?, Some(9));
    assert_eq!(split.next_key(Some(&9))?, None);
    if one {
        writeln!(io::stdout(), "not tested with one CPU: values of another")?;
        return Ok(());
    }
    for map in [&split, &recent] {
        map.update_on(&12, 1, &7)?;
        assert_eq!((map.get(&12)?, map.get_on(&12, 1)?), (vec![0, 7], 7));
        map.fill(&12, &8)?;
        assert_eq!(map.get(&12)?, [8, 8]);
        assert!(map.get_on(&12, 2).is_err());
        map.delete(&12)?;
    }

    // Linux rounds these values up to eight bytes when it copies them all.
    let threes: PerCpuHashMap<u32, [u32; 3]> = take(&mut app.object, "THREES")?;
    threes.fill(&1, &[1, 2, 3])?;
    threes.update_on(&1, 0, &[4, 5, 6])?;
    assert_eq!(threes.get(&1)?, [[4, 5, 6], [1, 2, 3]]);
    assert_eq!(threes.get_on(&1, 1)?, [1, 2, 3]);
    threes.delete(&1)?;
    Ok(())
}

fn arrays(app: &mut App) -> Result<()> {
    let words: Array<i32> = take(&mut app.object, "WORDS")?;
    let pairs: Array<Pair> = take(&mut app.object, "PAIRS")?;
    let tally: PerCpuArray<u64> = take(&mut app.object, "TALLY")?;
    let scratch: PerCpuArray<[u64; 128]> = take(&mut app.object, "SCRATCH")?;
    words.set(0, &-40)?;
    observe(app, "arrays", 2)?;
    part("maps: visits_places", || observe(app, "visits_places", 38))?;
    let one = alone()?;
    if !one {
        observe(app, "others_places", 39)?;
    }
    assert_eq!(words.get(1)?, -7);
    assert_eq!(pairs.get(1)?, pair(3, 4));
    let seen = tally.get(1)?;
    assert_eq!(seen, [6, 60][..seen.len()]);
    let sum: u64 = scratch.get(0)?.iter().map(|values| values[127]).sum();
    assert_eq!(sum, 9);
    tally.set(0, &vec![5; tally.cpus().len()])?;
    assert_eq!(tally.get(0)?, vec![5; tally.cpus().len()]);
    if one {
        return Ok(());
    }
    tally.set_on(0, 1, &6)?;
    assert_eq!((tally.get(0)?, tally.get_on(0, 1)?), (vec![5, 6], 6));
    tally.fill(0, &5)?;
    assert_eq!(tally.get(0)?, [5, 5]);
    assert!(tally.set_on(0, 2, &0).is_err());
    Ok(())
}

fn lines(app: &mut App) -> Result<()> {
    let order: Queue<u32> = take(&mut app.object, "ORDER")?;
    let pile: Queue<Pair> = take(&mut app.object, "PILE")?;
    let known: BloomFilter<u64> = take(&mut app.object, "KNOWN")?;
    let routes: HashMap<Prefix<4>, u32> = take(&mut app.object, "ROUTES")?;
    order.push(&40)?;
    known.insert(&40)?;
    routes.update(&Prefix::new(8, [10, 0, 0, 0]), &40, Update::Insert)?;
    observe(app, "lines", 3)?;
    part("maps: prefixes", || prefixes(app))?;

    assert_eq!(order.peek()?, Some(42));
    assert_eq!(order.pop()?, Some(42));
    assert_eq!(order.pop()?, Some(43));
    assert_eq!(order.pop()?, None);
    assert_eq!(order.peek()?, None);
    pile.push(&pair(7, 8))?;
    assert_eq!(pile.push(&pair(0, 0)).unwrap_err().raw_os_error(), Some(7));
    pile.push_replacing(&pair(9, 9))?;
    assert_eq!(pile.pop()?, Some(pair(9, 9)));
    assert_eq!(pile.pop()?, Some(pair(7, 8)));
    assert_eq!(pile.pop()?, None);
    assert!(known.contains(&41)?);
    assert!(!known.contains(&42)?);
    assert_eq!(routes.get(&Prefix::address([10, 1, 2, 3]))?, 40);
    assert!(routes.get(&Prefix::address([11, 0, 0, 0])).is_err());
    Ok(())
}

fn prefixes(app: &mut App) -> Result<()> {
    let traffic: HashMap<Prefix<8>, u64> = take(&mut app.object, "TRAFFIC")?;
    let home = Prefix::new(8, [10, 0, 0, 0, 0, 0, 0, 0]);
    traffic.update(&home, &40, Update::Insert)?;
    observe(app, "prefixes", 4)?;
    assert_eq!(traffic.get(&home)?, 42);
    Ok(())
}

fn rings(app: &mut App) -> Result<()> {
    let mut small = app.object.events::<u64>("SMALL")?;
    let mut large = app.object.events::<[u64; 128]>("LARGE")?;
    observe(app, "rings", 5)?;
    assert_eq!(small.read()?, Some(1));
    assert_eq!(small.read()?, Some(2));
    assert_eq!(small.read()?, None);
    for number in [3, 4] {
        let event = large.read()?.ok_or("missing event")?;
        assert_eq!(event[0], number);
        assert_eq!(event[127], number * 0x0101_0101_0101_0101);
    }
    assert_eq!(large.read()?, None);

    // Sleep first, and only then send. Look at the time, because the ring is
    // also ready when the wait ends by itself.
    let mut wakes = app.object.events::<u64>("WAKES")?;
    for (name, slot, expected) in [
        ("wake_after_discard", 33, &[1][..]),
        ("wake_after_quiet", 34, &[2, 3]),
    ] {
        let woken = thread::scope(|scope| -> Result<Duration> {
            // A reader can move to another thread but not be shared.
            let reader = &mut wakes;
            let sleeper = scope.spawn(move || {
                let start = Instant::now();
                reader
                    .wait(Duration::from_secs(10))
                    .map(|_| start.elapsed())
            });
            sleep(Duration::from_millis(100));
            observe(app, name, slot)?;
            Ok(sleeper.join().map_err(|_| "the sleeper failed")??)
        })?;
        assert!(
            woken < Duration::from_secs(5),
            "{name} did not wake the host"
        );
        for event in expected {
            assert_eq!(wakes.read()?, Some(*event));
        }
        assert_eq!(wakes.read()?, None);
    }
    Ok(())
}

/// Send events from the first CPU alone, as each CPU has its own buffer.
fn burst(app: &App, count: u64) -> Result<()> {
    let program = app.object.program("emit_frame").ok_or("missing program")?;
    let program = program.fd()?;
    thread::scope(|scope| {
        let sender = scope.spawn(|| -> io::Result<()> {
            pin_thread(0)?;
            for _ in 0..count {
                program
                    .test_run(&synthetic(), &mut [0; 128])
                    .map_err(io::Error::other)?;
            }
            Ok(())
        });
        sender.join().map_err(|_| "the sender failed")
    })??;
    Ok(())
}

fn perf(app: &mut App) -> Result<()> {
    let clocks: PerfArray = take(&mut app.object, "CLOCKS")?;
    clocks.count(Counter::CpuClock)?;
    assert!(clocks.count(Counter::CpuClock).is_err(), "filled twice");
    let array: PerfArray = take(&mut app.object, "EVENTS")?;
    let first = array.events::<Pair>(1)?;
    assert!(array.events::<Pair>(1).is_err(), "filled twice");

    // Without the reader, the program finds an empty place.
    drop(first);
    app.frame("emit_nowhere", 35, &synthetic())?;
    let mut events = array.events::<Pair>(1)?;
    assert!(!events.wait(Duration::ZERO)?);
    observe(app, "emit", 6)?;
    assert!(events.wait(Duration::from_secs(1))?);
    let sample = events.read()?.ok_or("missing event")?;
    assert_eq!(sample.event, pair(1, 2));
    assert!(sample.cpu < 2);
    assert_eq!(events.read()?, None);

    let frame = synthetic();
    for (name, slot, length) in [("emit_frame", 7, 14), ("emit_packet", 8, 20)] {
        app.frame(name, slot, &frame)?;
        let sample = events.read()?.ok_or("missing packet")?;
        assert_eq!(sample.event, pair(1, 2));
        assert_eq!(sample.rest[..length], frame[..length], "{name}");
    }

    // One page is soon full: an event has more than 32 bytes.
    let sent = page_size() / 32;
    burst(app, sent)?;
    let mut count = 0;
    while events.read()?.is_some() {
        count += 1;
    }

    // Linux reports the loss with the next event that finds room.
    burst(app, 1)?;
    while events.read()?.is_some() {
        count += 1;
    }
    assert!(events.lost() > 0);
    assert_eq!(count + events.lost(), sent + 1);
    writeln!(
        io::stdout(),
        "perf events: {count} read, {} lost",
        events.lost()
    )?;
    Ok(())
}

fn leaps(app: &mut App) -> Result<()> {
    let table: ProgramTable = take(&mut app.object, "NEXT")?;
    let program = app.object.program_mut("landed").ok_or("missing landed")?;
    program.load()?;
    table.set(1, program.fd()?)?;
    let program = app.object.program_mut("leap").ok_or("missing leap")?;
    program.load()?;
    let mut output = [0; 128];
    let run = program.fd()?.test_run(&synthetic(), &mut output)?;
    assert_eq!(run.return_value, 2, "the verdict of the second one");
    app.passed("landed", 10, 1)?;
    assert_eq!(app.notes.value(9)?, 1);
    Ok(())
}

fn nested(app: &mut App) -> Result<()> {
    let shard = app.object.inner_map("SHARDS")?;
    let shards: Descriptors<u32> = take(&mut app.object, "SHARDS")?;
    shards.insert(&1, &shard, Update::Any)?;
    assert_eq!(shards.id(&1)?, u64::from(shard.id()));
    let shard: HashMap<u32, u64> = shard.try_into()?;
    shard.update(&5, &40, Update::Any)?;
    observe(app, "nested", 11)?;
    assert_eq!(shard.get(&6)?, 41);
    Ok(())
}

fn named(app: &mut App) -> Result<()> {
    let named = app.object.inner_map("NAMED")?;
    let outer: Descriptors<u32> = take(&mut app.object, "NAMED")?;
    outer.insert(&7, &named, Update::Insert)?;
    let named: Array<u64> = named.try_into()?;
    named.set(1, &40)?;
    observe(app, "named", 40)?;
    assert_eq!(named.get(1)?, 43);
    outer.remove(&7)?;
    assert!(outer.id(&7).is_err());
    Ok(())
}

/// A descriptor for this process, which stands for its first thread.
fn this_process() -> Result<OwnedFd> {
    // SAFETY: This call takes numbers and returns a new descriptor.
    let status = unsafe { libc::syscall(libc::SYS_pidfd_open, std::process::id(), 0) };
    Ok(check(libc::c_int::try_from(status)?)?)
}

fn storages(app: &mut App) -> Result<()> {
    let threads: Storage<u64> = take(&mut app.object, "THREADS")?;
    let process = this_process()?;
    assert!(threads.get(&process).is_err());
    threads.set(&process, &40, Update::Insert)?;
    observe(app, "threads", 12)?;
    assert_eq!(threads.get(&process)?, 5);
    threads.delete(&process)?;
    assert!(threads.get(&process).is_err());

    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let groups: Storage<Pair> = take(&mut app.object, "GROUPS")?;
    let path = Path::new("/sys/fs/cgroup/fresh");
    let link = app.install(Hook::BtfTracePoint("cgroup_mkdir", &btf), "new_group")?;
    fs::create_dir(path)?;
    drop(link);
    app.passed("new_group", 13, 1)?;
    let group = File::open(path)?;
    assert_eq!(groups.get(&group)?, pair(1, 2));
    groups.set(&group, &pair(3, 4), Update::Replace)?;
    assert_eq!(groups.get(&group)?, pair(3, 4));
    fs::remove_dir(path)?;

    let files: Storage<u64> = take(&mut app.object, "FILES")?;
    let hook = btf.function_id("bpf_lsm_inode_mkdir")?;
    let takes = btf.definition_by_id(hook)?.signature();
    let program = match takes.ok_or("not a function")?.parameters().len() {
        3 => "new_directory",
        _ => "new_mapped_directory",
    };
    let link = app.install(Hook::Lsm("inode_mkdir", &btf), program)?;
    fs::create_dir_all("/tmp/one")?;
    fs::create_dir_all("/tmp/two")?;
    drop(link);
    app.passed(program, 14, 2)?;
    assert_eq!(files.get(File::open("/tmp")?)?, 2);
    assert!(files.get(File::open("/tmp/one")?).is_err());
    Ok(())
}

fn groups(app: &mut App, loopback: NonZeroU32) -> Result<()> {
    let members: Descriptors<u32> = take(&mut app.object, "MEMBERS")?;
    for (name, kind) in [
        ("CREATED", MapType::AttachedStorage),
        ("CREATED_SPLIT", MapType::PerCpuAttachedStorage),
    ] {
        let map = app.object.map(name).ok_or("missing map")?;
        assert_eq!(map.spec().layout.kind, kind.number());
    }
    let created: HashMap<u64, u64> = take(&mut app.object, "CREATED")?;
    let split: PerCpuHashMap<u64, u64> = take(&mut app.object, "CREATED_SPLIT")?;
    member(|group| {
        members.insert(&0, group, Update::Any)?;
        observe(app, "member", 16)?;
        let link = app.install(Hook::Tcx(loopback), "member_packet")?;
        UdpSocket::bind((LOCAL, 0))?.send_to(b"rsl!", (LOCAL, 5001))?;
        drop(link);
        app.passed("member_packet", 17, 1)?;

        let link = app.install(Hook::Cgroup(group.as_fd()), "created")?;
        for _ in 0..3 {
            UdpSocket::bind((LOCAL, 0))?;
        }
        app.passed("created", 15, 3)?;
        let id = group_id(group)?;
        assert_eq!(created.get(&id)?, 3);
        assert_eq!(split.get(&id)?.iter().sum::<u64>(), 6);
        drop(link);
        Ok(())
    })
}

/// Move data between the two ends of a connection inside the kernel.
fn streams(app: &mut App) -> Result<()> {
    let sockets: Storage<u64> = take(&mut app.object, "SOCKETS")?;
    let map = |app: &App, name| app.object.map(name).cloned().ok_or("missing map");
    let ends = map(app, "ENDS")?;
    let keyed = map(app, "KEYED_ENDS")?;
    let _echo = app.install(Hook::SocketMap(ends.as_fd()), "echo")?;
    let _bounce = app.install(Hook::SocketMap(keyed.as_fd()), "bounce")?;
    let (mut client, server) = {
        let mut both = None;
        member(|group| {
            let _join = app.install(Hook::Cgroup(group.as_fd()), "join")?;
            let listener = TcpListener::bind((LOCAL, 4300))?;
            let client = TcpStream::connect(listener.local_addr()?)?;
            both = Some((client, listener.accept()?.0));
            Ok(())
        })?;
        both.ok_or("no connection")?
    };
    app.passed("join, active", 26, 1)?;
    app.passed("join, passive", 27, 1)?;
    assert_eq!(sockets.get(&client)?, 10);
    assert_eq!(sockets.get(&server)?, 11);
    let ends: Descriptors<u32> = ends.try_into()?;
    let keyed: Descriptors<Pair> = keyed.try_into()?;
    assert_eq!(ends.id(&0)?, keyed.id(&pair(0, 0))?);
    assert_ne!(ends.id(&0)?, ends.id(&1)?);

    // 5 and 7 bytes never leave the client. 6 and 8 bytes come back from the
    // server without its application. The kernel sends the last answer over
    // the connection, where `echo` sees it once more.
    client.set_read_timeout(Some(Duration::from_secs(1)))?;
    for (text, sent, received) in [
        ("hello", 1, 0),
        ("answer", 2, 1),
        ("seventh", 3, 1),
        ("complete", 5, 2),
    ] {
        client.write_all(text.as_bytes())?;
        let mut answer = vec![0; text.len()];
        client
            .read_exact(&mut answer)
            .map_err(|error| format!("{text}: {error}"))?;
        assert_eq!(answer, text.as_bytes());
        assert_eq!(app.notes.count(28)?, sent, "{text}");
        assert_eq!(app.notes.count(29)?, received, "{text}");
    }
    server.set_nonblocking(true)?;
    assert!((&server).read(&mut [0; 8]).is_err());
    writeln!(io::stdout(), "two socket maps moved data both ways")?;
    Ok(())
}

fn servers(app: &mut App) -> Result<()> {
    let servers: Descriptors<u32> = take(&mut app.object, "SERVERS")?;
    let listener = TcpListener::bind((LOCAL, 0))?;
    servers.insert(&0, &listener, Update::Any)?;
    assert!(TcpStream::connect((LOCAL, 4000)).is_err());
    let namespace = File::open("/proc/self/ns/net")?;
    let link = app.install(Hook::Namespace(namespace.as_fd()), "answer")?;
    let client = TcpStream::connect((LOCAL, 4000))?;
    drop(link);
    app.passed("answer", 30, 1)?;
    let (accepted, _) = listener.accept()?;
    assert_eq!(accepted.peer_addr()?, client.local_addr()?);

    let group = [shared(4200)?, shared(4200)?];
    for socket in &group {
        socket.set_read_timeout(Some(Duration::from_millis(50)))?;
    }
    let shares: Descriptors<u32> = take(&mut app.object, "SHARED")?;
    shares.insert(&1, &group[1], Update::Any)?;
    servers.insert(&1, &group[0], Update::Any)?;
    for (name, slot, chosen) in [("choose", 31, 1), ("choose_shared", 32, 0)] {
        let program = app.object.program_mut(name).ok_or("missing program")?;
        program
            .load()
            .map_err(|error| format!("loading {name}: {error}"))?;
        program.fd()?.attach_socket(group[0].as_fd())?;
        for _ in 0..4 {
            UdpSocket::bind((LOCAL, 0))?.send_to(b"rsl!", (LOCAL, 4200))?;
            assert_eq!(group[chosen].recv(&mut [0; 8])?, 4, "{name}");
        }
        app.passed(name, slot, 4)?;
    }
    Ok(())
}

fn received(interface: &str) -> Result<u64> {
    let path = format!("/sys/class/net/{interface}/statistics/rx_packets");
    Ok(fs::read_to_string(path)?.trim().parse()?)
}

/// Pass frames from the loopback interface on to other places.
fn targets(app: &mut App, loopback: NonZeroU32) -> Result<()> {
    if !present("veth")? {
        writeln!(io::stdout(), "not tested without veth: device maps")?;
        return Ok(());
    }

    // IPv6 announces itself on a new interface, which would add to the counts.
    fs::write("/proc/sys/net/ipv6/conf/default/disable_ipv6", "1")?;
    let mut ends = Vec::new();
    for name in [c"rslone", c"rsltwo"] {
        let known =
            |entry: &io::Result<fs::DirEntry>| entry.as_ref().ok().map(fs::DirEntry::file_name);
        let before: Vec<_> = fs::read_dir("/sys/class/net")?.map(|e| known(&e)).collect();
        create("veth", name)?;
        let other = fs::read_dir("/sys/class/net")?
            .map(|e| known(&e))
            .find(|e| !before.contains(e) && e.as_deref() != name.to_str().ok().map(AsRef::as_ref))
            .flatten()
            .and_then(|e| e.into_string().ok())
            .ok_or("missing the other end")?;
        let [near, _] = enable_pair([name, &CString::new(other.as_str())?])?;
        ends.push((near, other));
    }
    let [(one, far_one), (two, far_two)] = &ends[..] else {
        return Err("two pairs".into());
    };
    let ports: DeviceMap = take(&mut app.object, "PORTS")?;
    let by_interface: DeviceMap = take(&mut app.object, "BY_INTERFACE")?;
    let workers: CpuMap = take(&mut app.object, "WORKERS")?;
    let receivers: Descriptors<u32> = take(&mut app.object, "RECEIVERS")?;
    for name in ["departing", "moved"] {
        let program = app.object.program_mut(name).ok_or("missing program")?;
        program
            .load()
            .map_err(|error| format!("loading {name}: {error}"))?;
    }
    let program = |name| app.object.program(name).ok_or("missing program");
    let queue = 64.try_into()?;
    ports.set(1, *one, Some(program("departing")?.fd()?))?;
    by_interface.set(1000, *two, None)?;
    let second = !alone()?;
    if second {
        workers.set(1, queue, Some(program("moved")?.fd()?))?;
        assert_eq!(workers.get(1)?.0, 64);
    }
    assert_eq!(ports.get(1)?.0, one.get());
    assert_ne!(ports.get(1)?.1, 0);
    assert_eq!(by_interface.get(1000)?, (two.get(), 0));
    let mut receiver = Receiver::open(loopback, libc::XDP_COPY)?;
    receivers.insert(&0, &receiver.socket, Update::Any)?;

    // XDP_TX.
    assert_eq!(app.frame("to_nobody", 23, &synthetic())?.0, 3);

    let pass = |app: &mut App, name: &str, slot: u32| -> Result<[u64; 2]> {
        let before = [received(far_one)?, received(far_two)?];
        let link: Link = app.install(Hook::Xdp(loopback, XdpMode::Generic), name)?;
        send(loopback)?;
        sleep(Duration::from_millis(50));
        drop(link);
        app.passed(name, slot, 1)?;
        Ok([
            received(far_one)? - before[0],
            received(far_two)? - before[1],
        ])
    };
    assert_eq!(pass(app, "by_index", 18)?, [1, 0]);
    app.noted("departing", 24, 1, one.get().into())?;
    assert_eq!(pass(app, "by_key", 19)?, [0, 1]);
    by_interface.set(1, *one, None)?;
    assert_eq!(pass(app, "to_all", 20)?, [1, 1]);
    if second {
        assert_eq!(pass(app, "to_cpu", 21)?, [0, 0]);
        app.noted("moved", 25, 1, 1)?;
    } else {
        writeln!(io::stdout(), "not tested with one processor: to_cpu")?;
    }
    assert_eq!(receiver.next(), None);
    assert_eq!(pass(app, "to_socket", 22)?, [0, 0]);
    assert_eq!(receiver.next().as_deref(), Some(&synthetic()[..]));
    ports.clear(1)?;
    assert!(ports.get(1).is_err());
    Ok(())
}

/// An `AF_XDP` socket with room for a few frames.
pub(super) struct Receiver {
    pub(super) socket: OwnedFd,
    frames: Shared,
    ring: Shared,
    offsets: libc::xdp_ring_offset,
}

/// Memory shared with the kernel.
struct Shared {
    start: *mut u8,
    bytes: usize,
}

impl Shared {
    /// Map a ring of a socket, or fresh memory without one.
    fn new(source: Option<(&OwnedFd, i64)>, bytes: usize) -> Result<Self> {
        let (fd, offset, flags) = match source {
            Some((socket, offset)) => (socket.as_raw_fd(), offset, libc::MAP_SHARED),
            None => (-1, 0, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS),
        };

        // SAFETY: This makes a new mapping and touches no other memory.
        let start = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                bytes,
                libc::PROT_READ | libc::PROT_WRITE,
                flags | libc::MAP_POPULATE,
                fd,
                offset,
            )
        };
        if start == libc::MAP_FAILED {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self {
            start: start.cast(),
            bytes,
        })
    }

    /// Address of a value inside the mapping.
    fn at<T>(&self, offset: u64) -> *mut T {
        let offset = usize::try_from(offset).expect("small offset");
        assert!(offset + size_of::<T>() <= self.bytes);

        // SAFETY: The assertion keeps the value inside.
        unsafe { self.start.add(offset).cast() }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: This is the complete mapping, and nothing borrows it.
        unsafe { libc::munmap(self.start.cast(), self.bytes) };
    }
}

const FRAME: u32 = 4096;
const FRAMES: u32 = 4;

impl Receiver {
    /// Receive from the first queue of an interface. `mode` says whether the
    /// driver writes into the socket's memory or Linux copies.
    pub(super) fn open(interface: NonZeroU32, mode: u16) -> Result<Self> {
        // SAFETY: Each call gets live values of the sizes that are passed.
        unsafe {
            let socket = check(libc::socket(libc::AF_XDP, libc::SOCK_RAW, 0))?;
            let fd = socket.as_raw_fd();
            let frames = Shared::new(None, (FRAME * FRAMES) as usize)?;
            let mut memory: libc::xdp_umem_reg = std::mem::zeroed();
            memory.addr = frames.start.expose_provenance() as u64;
            memory.len = u64::from(FRAME * FRAMES);
            memory.chunk_size = FRAME;
            let set = |option, value: *const libc::c_void, size: usize| -> Result<()> {
                let size = libc::socklen_t::try_from(size)?;
                if libc::setsockopt(fd, libc::SOL_XDP, option, value, size) != 0 {
                    return Err(io::Error::last_os_error().into());
                }
                Ok(())
            };
            let memory_size = size_of_val(&memory);
            set(libc::XDP_UMEM_REG, (&raw const memory).cast(), memory_size)?;
            let entries = FRAMES;
            for ring in [
                libc::XDP_UMEM_FILL_RING,
                libc::XDP_UMEM_COMPLETION_RING,
                libc::XDP_RX_RING,
            ] {
                set(ring, (&raw const entries).cast(), 4)?;
            }
            let mut offsets: libc::xdp_mmap_offsets = std::mem::zeroed();
            let mut size = libc::socklen_t::try_from(size_of_val(&offsets))?;
            let status = libc::getsockopt(
                fd,
                libc::SOL_XDP,
                libc::XDP_MMAP_OFFSETS,
                (&raw mut offsets).cast(),
                &raw mut size,
            );
            if status != 0 {
                return Err(io::Error::last_os_error().into());
            }

            // Hand all frames to the kernel.
            let fill = Shared::new(
                Some((&socket, i64::try_from(libc::XDP_UMEM_PGOFF_FILL_RING)?)),
                4096,
            )?;
            for index in 0..u64::from(FRAMES) {
                fill.at::<u64>(offsets.fr.desc + 8 * index)
                    .write(index * u64::from(FRAME));
            }
            fill.at::<u32>(offsets.fr.producer).write_volatile(FRAMES);

            let ring = Shared::new(Some((&socket, libc::XDP_PGOFF_RX_RING)), 4096)?;
            let mut address: libc::sockaddr_xdp = std::mem::zeroed();
            address.sxdp_family = libc::sa_family_t::try_from(libc::AF_XDP)?;
            address.sxdp_flags = mode;
            address.sxdp_ifindex = interface.get();
            let size = libc::socklen_t::try_from(size_of_val(&address))?;
            if libc::bind(fd, (&raw const address).cast(), size) != 0 {
                return Err(io::Error::last_os_error().into());
            }
            Ok(Self {
                socket,
                frames,
                ring,
                offsets: offsets.rx,
            })
        }
    }

    /// Take a frame out of the ring.
    pub(super) fn next(&mut self) -> Option<Vec<u8>> {
        // SAFETY: Linux writes a descriptor before it moves the producer
        // number, which this reads first, and each stays inside its mapping.
        unsafe {
            let consumer = self.ring.at::<u32>(self.offsets.consumer);
            let position = consumer.read_volatile();
            let producer = AtomicU32::from_ptr(self.ring.at(self.offsets.producer));
            if producer.load(Ordering::Acquire) == position {
                return None;
            }
            let index = u64::from(position % FRAMES);
            let frame = self
                .ring
                .at::<libc::xdp_desc>(self.offsets.desc + 16 * index)
                .read();
            let bytes = (0..u64::from(frame.len))
                .map(|offset| self.frames.at::<u8>(frame.addr + offset).read())
                .collect();
            AtomicU32::from_ptr(consumer).store(position + 1, Ordering::Release);
            Some(bytes)
        }
    }
}
