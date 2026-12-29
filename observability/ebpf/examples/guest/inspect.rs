//! Ask Linux about the programs, maps and links of the object `inspect`.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::num::{NonZeroU32, NonZeroU64};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process;
use std::thread;
use std::time::{Duration, Instant};

use rsl_ebpf::Stream;
use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::inspect::{self, At, Attachment, IteratorScope};
use rsl_ebpf::program::{
    AttachOptions, Counter, Hook, Link, Netfilter, Position, ProbeFile, Protocol, Sampling, Stage,
    Walk, XdpMode,
};
use rsl_ebpf::uapi::{AttachType, LinkType, ProgramType};

use super::functions::joint_trampolines;
use super::helpers::App;
use super::loading;
use super::network::{check, netkit_pair, socket_map};
use super::packets::{cgroups, enable};
use super::timers::{call, load};
use super::{Result, group_id, part};

/// Functions that every kernel with `CONFIG_NET` has for tests like this.
const TESTS: [&str; 2] = ["bpf_fentry_test1", "bpf_fentry_test2"];

/// The network namespace of this process.
const NAMESPACE: &str = "/proc/self/ns/net";

pub(super) fn run() -> Result<()> {
    let loopback = enable(c"lo")?;
    cgroups()?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let bytes = fs::read("/inspect.o")?;
    let image = Image::parse(&bytes)?;
    let plan = image.bind_for(&Globals::default(), &btf)?;
    let mut app = App::load("inspect", &plan)?;

    part("inspect: streams", || streams(&mut app))?;
    part("inspect: program", || program(&mut app))?;
    part("inspect: runtime", || runtime(&app))?;
    part("inspect: kept_map", || {
        kept_map(App::load("inspect", &plan)?)
    })?;
    part("inspect: loading", || loading::run(&plan))?;

    part("inspect: functions", || functions(&mut app, &btf))?;
    part("inspect: application", || application(&mut app))?;
    part("inspect: packets", || packets(&mut app, loopback))?;
    part("inspect: groups", || groups(&mut app, &btf))?;
    part("inspect: chain", || chain(&mut app, loopback))?;
    part("inspect: descriptors", || descriptors(&mut app))?;
    part("inspect: refusals", || refusals(&app))
}

/// Text of a program, and what Linux adds.
fn streams(app: &mut App) -> Result<()> {
    // The name of a thread can be any bytes.
    // SAFETY: PR_SET_NAME reads a terminated string of up to 16 bytes.
    let status = unsafe { libc::prctl(libc::PR_SET_NAME, c"\xffodd".as_ptr()) };
    assert_eq!(status, 0);
    call(app, "speak", 0)?;
    let program = app.program("speak")?;

    // A reader with little room gets the rest later.
    let mut output = program.output(Stream::Output);
    let mut start = [0; 3];
    assert_eq!(output.read(&mut start)?, 3);
    assert_eq!(&start, b"pla");
    let mut rest = Vec::new();
    output.read_to_end(&mut rest)?;
    assert_eq!(rest, b"in\n-3 of 1099511627776 by \xffodd\n");
    assert_eq!(output.read(&mut start)?, 0);

    let mut errors = Vec::new();
    program.output(Stream::Errors).read_to_end(&mut errors)?;

    // Linux names the thread too.
    let errors = String::from_utf8_lossy(&errors);
    assert!(errors.starts_with("wrong\n"), "{errors}");
    if cfg!(target_arch = "riscv64") {
        writeln!(
            io::stdout(),
            "not tested on this processor: calls in the text"
        )?;
    } else {
        assert!(errors.contains("speak"), "{errors}");

        // It knows the source, here a function of this crate that became a
        // part of the program.
        assert!(errors.contains(" @ print.rs:"), "{errors}");
    }

    call(app, "shout", 1)?;
    let mut text = Vec::new();
    let mut output = app.program("shout")?.output(Stream::Output);
    output.read_to_end(&mut text)?;
    assert!((90_000..=100_000).contains(&text.len()), "{}", text.len());
    app.program("shout")?.run(&mut [])?;
    assert!(output.read(&mut start)? > 0, "room again after reading");
    writeln!(io::stdout(), "streams carried {} bytes", text.len())?;
    Ok(())
}

fn program(app: &mut App) -> Result<()> {
    load(app, "plain")?;
    let plain = app.program("plain")?;
    let info = plain.info()?;
    assert_eq!(info.name, "plain");
    assert_eq!(info.kind, Some(ProgramType::Syscall));
    assert_eq!((info.user, info.gpl, info.interface), (0, true, None));
    assert_eq!(info.target, None);
    assert_ne!(info.tag, [0; 8]);
    assert!(info.verified_instructions > 10);
    let up: f64 = fs::read_to_string("/proc/uptime")?
        .split(' ')
        .next()
        .ok_or("empty uptime")?
        .parse()?;
    let age = up - info.loaded.as_secs_f64();
    assert!((-0.1..60.0).contains(&age), "loaded {age} s ago");

    // Its maps are the two of the notes and the constants.
    let mut names = Vec::new();
    for &id in &info.maps {
        names.push(String::from_utf8_lossy(inspect::map(id)?.spec().name).into_owned());
    }
    names.sort();
    assert_eq!(names, [".rodata", "CALLS", "LAST"]);
    let types = inspect::types(info.types.ok_or("no types")?)?;
    Btf::parse(&types)?.function_id("plain")?;

    // Found by ID and in the lists.
    assert_eq!(inspect::program(info.id)?.info()?, info);
    let mut found = false;
    for other in inspect::programs() {
        found |= other?.info()?.id == info.id;
    }
    assert!(found, "plain is not in the list");
    let count = inspect::maps().collect::<io::Result<Vec<_>>>()?.len();
    assert!(count >= 3, "{count} maps");

    let translated = plain.translated()?;
    assert!(translated.len() > 80 && translated.len() % 8 == 0);
    let native = plain.native()?;
    assert!(native.len() > 80);

    // The functions that the program inlines have their own files.
    let lines = plain.lines()?;
    let last = lines.last().ok_or("no lines")?;
    assert!((last.instruction as usize) < translated.len() / 8);
    assert!(lines.is_sorted_by_key(|line| line.instruction));
    let own = lines.iter().find(|line| {
        line.file.ends_with("bin/inspect.rs") && line.text.trim() == "print!(\"counted %d\", 5);"
    });
    assert!(own.is_some_and(|line| line.line > 30), "{lines:?}");

    // Nobody sees addresses now, so nobody sees native code.
    fs::write("/proc/sys/kernel/kptr_restrict", "2")?;
    let hidden = plain.native().map_err(|error| error.kind());
    fs::write("/proc/sys/kernel/kptr_restrict", "0")?;
    assert_eq!(hidden.err(), Some(ErrorKind::PermissionDenied));
    assert_eq!(plain.native()?.len(), native.len());
    writeln!(
        io::stdout(),
        "program {} has {} translated and {} native bytes",
        info.id,
        translated.len(),
        native.len()
    )?;
    Ok(())
}

fn runtime(app: &App) -> Result<()> {
    let plain = app.program("plain")?;
    let run = || plain.run(&mut []);
    let before = plain.stats()?;
    run()?;
    assert_eq!(plain.stats()?, before, "nobody measures");
    let first = inspect::measure_runtime()?;
    let second = inspect::measure_runtime()?;
    run()?;
    drop(first);
    run()?;
    drop(second);
    run()?;
    let after = plain.stats()?;
    assert_eq!(after.runs, before.runs + 2);
    assert!(after.runtime > before.runtime);
    writeln!(io::stdout(), "two measured runs in {:?}", after.runtime)?;
    Ok(())
}

/// A map that only a program keeps, without using it.
fn kept_map(mut app: App) -> Result<()> {
    load(&mut app, "plain")?;
    let id = app.program("plain")?.info()?.id;
    let program = inspect::program(id)?;
    let labels = app.object.take_map("LABELS").ok_or("missing LABELS")?;
    let before = program.info()?.maps;
    program.bind_map(&labels)?;
    program.bind_map(&labels)?;
    let after = program.info()?.maps;
    assert_eq!(after.len(), before.len() + 1);
    let added = labels.id();
    assert!(after.contains(&added) && !before.contains(&added));
    drop((labels, app));
    assert_eq!(inspect::map(added)?.spec().name, b"LABELS");
    drop(program);

    // Linux frees a program and its maps in its own time.
    let start = Instant::now();
    while inspect::map(added).is_ok() {
        if start.elapsed() > Duration::from_secs(5) {
            return Err("the map outlived its program".into());
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        inspect::program(id).err().map(|error| error.kind()),
        Some(ErrorKind::NotFound)
    );
    writeln!(io::stdout(), "a program kept a map that it does not use")?;
    Ok(())
}

/// Attach a program, find its link by ID and get the place.
fn place(
    app: &mut App,
    name: &str,
    hook: Hook<'_>,
    options: &AttachOptions<'_>,
    kind: LinkType,
) -> Result<(Link, Attachment)> {
    let loaded = (app.object.program_mut(name)).filter(|program| program.fd().is_ok());
    let link = match loaded {
        Some(program) => hook.attach_with(program, options),
        None => hook.install_with(&mut app.object, name, options),
    };
    let link = link.map_err(|error| format!("placing {name}: {error}"))?;
    let info = link.info()?;
    assert_eq!(info.kind, Some(kind), "{name}");
    let program = app.program(name)?.info()?.id;
    assert_eq!(info.program, NonZeroU32::new(program), "{name}");
    assert_eq!(link.program()?.info()?.id, program, "{name}");
    assert_eq!(inspect::link(info.id)?.info()?, info, "{name}");
    let mut found = false;
    for other in inspect::links() {
        found |= other?.info()?.id == info.id;
    }
    assert!(found, "{name} is not in the list");
    writeln!(io::stdout(), "{name}: {:?}", info.attachment)?;
    Ok((link, info.attachment))
}

fn functions(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let plain = AttachOptions::new();
    let cookie = AttachOptions::new().cookie(77);

    let hook = Hook::RawTracePoint("sys_enter");
    let (_, at) = place(app, "raw", hook, &cookie, LinkType::RawTracePoint)?;
    let expected = Attachment::RawTracePoint {
        name: "sys_enter".into(),
        cookie: 77,
    };
    assert_eq!(at, expected);

    let function = btf.function_id(TESTS[0])?;
    let hook = Hook::Function(TESTS[0], btf);
    let (_link, at) = place(app, "entry", hook, &cookie, LinkType::Tracing)?;
    let Attachment::Function { object, .. } = at else {
        return Err("fentry is no function".into());
    };
    let expected = Attachment::Function {
        kind: Some(AttachType::FEntry),
        object,
        function,
        cookie: 77,
    };
    assert_eq!(at, expected);
    let types = inspect::types(NonZeroU32::new(object).ok_or("no types")?)?;
    assert_eq!(Btf::parse(&types)?.function_id(TESTS[0])?, function);
    let target = app.program("entry")?.info()?.target;
    let target = target.ok_or("no target")?;
    assert_eq!((target.types, target.id), (object, function));

    let hook = Hook::Function("bpf_modify_return_test", btf);
    let (_, at) = place(app, "modify", hook, &plain, LinkType::Tracing)?;
    assert!(matches!(
        at,
        Attachment::Function {
            kind: Some(AttachType::ModifyReturn),
            ..
        }
    ));

    // Linux attaches a typed tracepoint program like an untyped one.
    let hook = Hook::BtfTracePoint("sys_enter", btf);
    let (_, at) = place(app, "typed", hook, &plain, LinkType::RawTracePoint)?;
    let expected = Attachment::RawTracePoint {
        name: "sys_enter".into(),
        cookie: 0,
    };
    assert_eq!(at, expected);

    if joint_trampolines()? {
        entries(app, btf, object, function)?;
    }
    probes(app)?;
    walks(app, btf)
}

/// One program at the entries of many functions.
fn entries(app: &mut App, btf: &Btf<'_>, object: u32, function: u32) -> Result<()> {
    let cookies = AttachOptions::new().cookies(&[5, 6]);
    let hook = Hook::Functions(&TESTS, btf);
    let (_, at) = place(app, "entries", hook, &cookies, LinkType::TracingMulti)?;
    let Attachment::Functions {
        kind,
        types,
        functions,
    } = at
    else {
        return Err("fentry_multi has no functions".into());
    };
    assert_eq!((kind, types), (Some(AttachType::FEntryMulti), object));
    let mut seen: Vec<_> = (functions.iter())
        .map(|place| (place.function, place.cookie, place.address != 0))
        .collect();
    seen.sort_unstable();
    let mut expected = [(function, 5, true), (btf.function_id(TESTS[1])?, 6, true)];
    expected.sort_unstable();
    assert_eq!(seen, expected);
    Ok(())
}

fn probes(app: &mut App) -> Result<()> {
    let cookie = AttachOptions::new().cookie(77);
    let cookies = AttachOptions::new().cookies(&[5, 6]);
    let hook = Hook::KProbe(TESTS[0]);
    let (link, at) = place(app, "probe", hook, &cookie, LinkType::PerfEvent)?;
    let Attachment::KProbe { address, .. } = at else {
        return Err("kprobe is no probe".into());
    };
    let expected = Attachment::KProbe {
        function: TESTS[0].into(),
        offset: 0,
        address,
        returns: false,
        missed: 0,
        cookie: 77,
    };
    assert_eq!(at, expected);
    assert_ne!(address, 0);
    fs::write("/proc/sys/kernel/kptr_restrict", "2")?;
    let hidden = link.info();
    fs::write("/proc/sys/kernel/kptr_restrict", "0")?;
    assert!(matches!(
        hidden?.attachment,
        Attachment::KProbe { address: 0, .. }
    ));

    for (name, returned) in [("returns", true), ("session", false)] {
        let hook = Hook::KProbes(&TESTS);
        let (_, at) = place(app, name, hook, &cookies, LinkType::KProbeMulti)?;
        let Attachment::KProbes {
            functions,
            returns,
            missed,
        } = at
        else {
            return Err("kprobe_multi has no functions".into());
        };
        assert_eq!((returns, missed), (returned, 0));
        let mut seen: Vec<_> = functions.iter().map(|place| place.cookie).collect();
        seen.sort_unstable();
        assert_eq!(seen, [5, 6]);

        // A single probe goes behind the function's `endbr64`, if it has one.
        let same = |start: u64| start == address || start + 4 == address;
        let places: Vec<_> = functions.iter().map(|place| place.address).collect();
        assert!(
            places.iter().any(|&start| same(start)),
            "{places:x?} {address:x}"
        );
    }

    let hook = Hook::TracePoint {
        category: "sched",
        event: "sched_switch",
    };
    let (_, at) = place(app, "event", hook, &cookie, LinkType::PerfEvent)?;
    let expected = Attachment::TracePoint {
        name: "sched_switch".into(),
        cookie: 77,
    };
    assert_eq!(at, expected);

    // Software counter number 1 is the task clock. Linux replaces the kind by
    // the number under which it registered that clock.
    let hook = Hook::PerfEvent(Sampling::period(Counter::TaskClock, 1_000_000)?);
    let (_, at) = place(app, "sample", hook, &cookie, LinkType::PerfEvent)?;
    let Attachment::PerfEvent {
        kind: _,
        config: 1,
        cookie: 77,
    } = at
    else {
        return Err(format!("the clock is {at:?}").into());
    };

    Ok(())
}

fn walks(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let labels = app.object.take_map("LABELS").ok_or("missing LABELS")?;
    let hook = Hook::Iterator("task", btf);
    let one = NonZeroU32::MIN;
    for (walk, expected) in [
        (None, IteratorScope::All),
        (Some(Walk::Thread(one)), IteratorScope::Thread(one)),
        (Some(Walk::Process(one)), IteratorScope::Process(one)),
    ] {
        let options = walk.map_or(AttachOptions::new(), |walk| AttachOptions::new().walk(walk));
        let (_, at) = place(app, "tasks", hook, &options, LinkType::Iter)?;
        let expected = Attachment::Iterator {
            objects: "task".into(),
            scope: expected,
        };
        assert_eq!(at, expected);
    }

    let hook = Hook::Iterator("bpf_map_elem", btf);
    let options = AttachOptions::new().walk(Walk::Map(labels.as_fd()));
    let (_, at) = place(app, "elements", hook, &options, LinkType::Iter)?;
    let Attachment::Iterator {
        scope: IteratorScope::Map(id),
        ..
    } = at
    else {
        return Err(format!("not a walk over a map: {at:?}").into());
    };
    assert_eq!(id, labels.id());
    Ok(())
}

#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn rsl_inspected(n: u64) -> u64 {
    std::hint::black_box(n) + 1
}

/// The length of the first instruction of [`rsl_inspected`].
fn first_instruction() -> u64 {
    if cfg!(target_arch = "x86_64") {
        1
    } else if cfg!(target_arch = "s390x") {
        // SAFETY: The function has at least one instruction, which is readable.
        let first = unsafe { *(rsl_inspected as *const u8) };

        // The first two bits tell the length.
        match first >> 6 {
            0 => 2,
            3 => 6,
            _ => 4,
        }
    } else {
        4
    }
}

fn application(app: &mut App) -> Result<()> {
    assert_eq!(rsl_inspected(1), 2);
    let program = fs::read_link("/proc/self/exe")?;
    let file = ProbeFile::current()?;
    let function = file.function("rsl_inspected")?;
    let offset = function.offset();

    let cookie = AttachOptions::new().cookie(77);
    let hook = Hook::UProbe(&function);
    let (_, at) = place(app, "leave", hook, &cookie, LinkType::PerfEvent)?;
    let Attachment::UProbe { file: opened, .. } = &at else {
        return Err("uretprobe is no probe".into());
    };
    // Linux repeats the path that the loader gave, which names its open file.
    assert_eq!(fs::read_link(opened)?, program);
    let expected = Attachment::UProbe {
        file: opened.clone(),
        offset,
        counter: 0,
        returns: true,
        cookie: 77,
    };
    assert_eq!(at, expected);

    // The place of a second instruction.
    let next = offset + first_instruction();
    let both = [file.at(offset), file.at(next)];
    let cookies = AttachOptions::new().cookies(&[5, 6]);
    let hook = Hook::UProbes(&both);
    let (_, at) = place(app, "sites", hook, &cookies, LinkType::UProbeMulti)?;
    let Attachment::UProbes {
        file,
        probes,
        returns,
        process: covered,
    } = at
    else {
        return Err("uprobe_multi has no probes".into());
    };

    // A probe covers its own process unless it asks for more.
    let own = NonZeroU32::new(process::id());
    assert_eq!((file, returns, covered), (program, false, own));
    let seen: Vec<_> = (probes.iter())
        .map(|probe| (probe.offset, probe.counter, probe.cookie))
        .collect();
    assert_eq!(seen, [(offset, 0, 5), (next, 0, 6)]);
    Ok(())
}

fn packets(app: &mut App, loopback: NonZeroU32) -> Result<()> {
    let plain = AttachOptions::new();
    let hook = Hook::Xdp(loopback, XdpMode::Generic);
    let (_, at) = place(app, "frames", hook, &plain, LinkType::Xdp)?;
    let interface = Some(loopback);
    assert_eq!(at, Attachment::Xdp { interface });

    let filter = Netfilter::new(Protocol::Ipv6, Stage::LocalIn).priority(-5);
    let hook = Hook::Netfilter(filter);
    let (_, at) = place(app, "filter", hook, &plain, LinkType::Netfilter)?;
    let expected = Attachment::Netfilter {
        protocol: Protocol::Ipv6,
        stage: Stage::LocalIn,
        priority: -5,
        defragment: false,
    };
    assert_eq!(at, expected);

    let namespace = File::open(NAMESPACE)?;
    let hook = Hook::Namespace(namespace.as_fd());
    let (link, at) = place(app, "lookup", hook, &plain, LinkType::Netns)?;
    let expected = Attachment::Namespace {
        inode: u32::try_from(namespace.metadata()?.ino())?,
        kind: Some(AttachType::SkLookup),
    };
    assert_eq!(at, expected);
    let list = |file: &OwnedFd, kind| inspect::attached(At::File(file.as_fd()), kind);
    let namespace = OwnedFd::from(namespace);
    let chain = list(&namespace, AttachType::SkLookup)?;
    assert_eq!(chain.programs.len(), 1);
    assert_eq!(chain.programs[0].program, link.program_id()?);
    assert_eq!((chain.programs[0].link, chain.revision), (None, None));
    drop(link);
    assert_eq!(list(&namespace, AttachType::SkLookup)?.programs, []);

    let map = socket_map()?;
    let hook = Hook::SocketMap(map.as_fd());
    let (link, at) = place(app, "message", hook, &plain, LinkType::SockMap)?;
    let facts = fs::read_to_string(format!("/proc/self/fdinfo/{}", map.as_raw_fd()))?;
    let id = facts.lines().find_map(|line| line.strip_prefix("map_id:"));
    let expected = Attachment::SocketMap {
        map: id.ok_or("no map ID")?.trim().parse()?,
        kind: Some(AttachType::SkMsgVerdict),
    };
    assert_eq!(at, expected);
    let chain = list(&map, AttachType::SkMsgVerdict)?;
    assert_eq!(chain.programs[0].program, link.program_id()?);

    let [primary, peer] = netkit_pair()?;
    let hook = Hook::Netkit(primary);
    let (link, at) = place(app, "peer", hook, &plain, LinkType::Netkit)?;
    let expected = Attachment::Netkit {
        interface: Some(peer),
        kind: Some(AttachType::NetkitPeer),
    };
    assert_eq!(at, expected);
    let chain = inspect::attached(At::Interface(primary), AttachType::NetkitPeer)?;
    assert_eq!(chain.programs[0].program, link.program_id()?);
    assert_eq!(chain.programs[0].link, NonZeroU32::new(link.info()?.id));
    Ok(())
}

/// A group, one in it, and a program on each.
fn groups(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let paths = ["/sys/fs/cgroup/outer", "/sys/fs/cgroup/outer/inner"].map(Path::new);
    fs::create_dir(paths[0])?;
    fs::create_dir(paths[1])?;
    let [outer, inner] = [File::open(paths[0])?, File::open(paths[1])?];
    let plain = AttachOptions::new();
    let mut links = Vec::new();
    for (name, group) in [("upper", &outer), ("lower", &inner)] {
        let hook = Hook::Cgroup(group.as_fd());
        let (link, at) = place(app, name, hook, &plain, LinkType::Cgroup)?;
        let expected = Attachment::Cgroup {
            cgroup: NonZeroU64::new(group_id(group)?),
            kind: Some(AttachType::CgroupInetSockCreate),
        };
        assert_eq!(at, expected);
        links.push(link);
    }
    let [upper, lower] = [links[0].program_id()?, links[1].program_id()?];
    let kind = AttachType::CgroupInetSockCreate;
    for (group, own, all) in [
        (&outer, upper, vec![upper]),
        (&inner, lower, vec![lower, upper]),
    ] {
        let chain = inspect::attached(At::File(group.as_fd()), kind)?;
        assert_eq!(chain.programs.len(), 1);
        assert_eq!(chain.programs[0].program, own);
        assert_eq!((chain.programs[0].link, chain.flags), (None, 2));
        assert!(chain.revision.is_some());
        assert_eq!(inspect::effective(group.as_fd(), kind)?, all);
    }

    let hook = Hook::LsmCgroup("socket_bind", btf, inner.as_fd());
    let (link, _) = place(app, "bind", hook, &plain, LinkType::Cgroup)?;
    let chain = inspect::attached(At::File(inner.as_fd()), AttachType::LsmCgroup)?;
    assert_eq!(chain.programs.len(), 1);
    assert_eq!(chain.programs[0].program, link.program_id()?);
    assert_eq!((chain.flags, chain.programs[0].flags), (0, 2));

    // The group ends before its link.
    fs::remove_dir(paths[1])?;
    drop(inner);
    fs::remove_dir(paths[0])?;
    let start = Instant::now();
    while links[1].info()?.attachment
        != (Attachment::Cgroup {
            cgroup: None,
            kind: Some(kind),
        })
    {
        if start.elapsed() > Duration::from_secs(5) {
            return Err("the link still names a removed group".into());
        }
        thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

fn chain(app: &mut App, loopback: NonZeroU32) -> Result<()> {
    let hook = Hook::Tcx(loopback);
    let query = || inspect::attached(At::Interface(loopback), AttachType::TcxIngress);
    assert_eq!(query()?.programs, []);
    let plain = AttachOptions::new();
    let (first, at) = place(app, "first", hook, &plain, LinkType::Tcx)?;
    let expected = Attachment::Tcx {
        interface: Some(loopback),
        kind: Some(AttachType::TcxIngress),
    };
    assert_eq!(at, expected);
    let one = query()?;
    let front = AttachOptions::new().position(Position::First);
    let (second, _) = place(app, "second", hook, &front, LinkType::Tcx)?;
    let two = query()?;
    let mut expected = Vec::new();
    for link in [&second, &first] {
        expected.push((link.program_id()?, NonZeroU32::new(link.info()?.id)));
    }
    let seen: Vec<_> = (two.programs.iter())
        .map(|entry| (entry.program, entry.link))
        .collect();
    assert_eq!(seen, expected);
    assert_eq!(one.programs, two.programs[1..]);
    let revisions = [one.revision, two.revision].map(|r| r.map_or(0, NonZeroU64::get));
    assert_eq!(revisions[0] + 1, revisions[1]);

    // The revision that was read guards the next change.
    drop(second);
    let stale = AttachOptions::new().revision(revisions[1]);
    assert!(
        hook.attach_with(app.object.program("second").ok_or("missing")?, &stale)
            .is_err()
    );
    let now = query()?.revision.ok_or("no revision")?.get();
    let fresh = AttachOptions::new().revision(now);
    hook.attach_with(app.object.program("second").ok_or("missing")?, &fresh)?
        .detach()?;
    Ok(())
}

/// What a process has open.
fn descriptors(app: &mut App) -> Result<()> {
    let me = NonZeroU32::new(process::id()).ok_or("no process ID")?;
    let hook = Hook::RawTracePoint("sys_enter");
    let (link, _) = place(
        app,
        "raw",
        hook,
        &AttachOptions::new(),
        LinkType::RawTracePoint,
    )?;
    let seen = inspect::opened(me, link.as_fd().as_raw_fd())?;
    assert_eq!(seen.program, link.program_id()?);
    let expected = Attachment::RawTracePoint {
        name: "sys_enter".into(),
        cookie: 0,
    };
    assert_eq!(seen.attachment, expected);

    // The way of old tools: an event without a link.
    if app.program("event").is_err() {
        let program = app.object.program_mut("event").ok_or("missing event")?;
        program.load()?;
    }
    let program = app.program("event")?;
    let event = old_tracepoint(program.as_fd().as_raw_fd())?;
    let seen = inspect::opened(me, event.as_raw_fd())?;
    assert_eq!(seen.program, program.info()?.id);
    let expected = Attachment::TracePoint {
        name: "sched_switch".into(),
        cookie: 0,
    };
    assert_eq!(seen.attachment, expected);

    let file = File::open("/proc/self/stat")?;
    let error = inspect::opened(me, file.as_raw_fd()).err();
    assert_eq!(error.map(|e| e.kind()), Some(ErrorKind::Unsupported));
    let error = inspect::opened(NonZeroU32::MAX, 0).err();
    assert_eq!(error.map(|e| e.kind()), Some(ErrorKind::NotFound));
    let error = inspect::opened(me, -1).err();
    assert_eq!(error.map(|e| e.kind()), Some(ErrorKind::InvalidInput));
    writeln!(io::stdout(), "programs behind two descriptors")?;
    Ok(())
}

fn old_tracepoint(program: i32) -> Result<OwnedFd> {
    const TRACEPOINT: u32 = 2;
    const SET_BPF: libc::Ioctl = libc::_IOW::<u32>(b'$' as u32, 8);
    let id = fs::read_to_string("/sys/kernel/tracing/events/sched/sched_switch/id")?;
    let mut attributes = [0u8; 64];
    attributes[..4].copy_from_slice(&TRACEPOINT.to_ne_bytes());
    attributes[4..8].copy_from_slice(&64u32.to_ne_bytes());
    attributes[8..16].copy_from_slice(&id.trim().parse::<u64>()?.to_ne_bytes());

    // SAFETY: perf_event_open reads the 64 bytes that the attributes state,
    // and the request takes the number of a descriptor.
    unsafe {
        let event = libc::syscall(libc::SYS_perf_event_open, attributes.as_ptr(), -1, 0, -1, 0);
        let event = check(libc::c_int::try_from(event)?)?;
        if libc::ioctl(event.as_raw_fd(), SET_BPF, program) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(event)
    }
}

/// Requests for the wrong place, and a thread without any right.
fn refusals(app: &App) -> Result<()> {
    let namespace = File::open(NAMESPACE)?;
    let wrong = [
        inspect::attached(At::File(namespace.as_fd()), AttachType::TcxIngress),
        inspect::attached(At::Interface(NonZeroU32::MIN), AttachType::SkLookup),
        inspect::attached(At::File(namespace.as_fd()), AttachType::FEntry),
    ];
    for result in wrong {
        let kind = result.err().map(|error| error.kind());
        assert_eq!(kind, Some(ErrorKind::InvalidInput));
    }
    for error in [
        inspect::program(u32::MAX).err(),
        inspect::map(u32::MAX).err(),
        inspect::link(u32::MAX).err(),
    ] {
        assert_eq!(error.map(|e| e.kind()), Some(ErrorKind::NotFound));
    }

    // Not every processor can load the first one, which has a target.
    let entry = app.program("entry").or_else(|_| app.program("event"))?;
    let known = entry.info()?;
    thread::scope(|scope| {
        let unprivileged = scope.spawn(|| -> io::Result<()> {
            // SAFETY: The raw call takes numbers, and changes only this
            // thread. The wrapper of the C library changes all.
            if unsafe { libc::syscall(libc::SYS_setresuid, 1000, 1000, 1000) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let denied = Some(ErrorKind::PermissionDenied);
            let mut programs = inspect::programs();
            let first = programs.next().and_then(io::Result::err);
            assert_eq!(first.map(|error| error.kind()), denied);
            assert!(programs.next().is_none());
            let kind = |error: Option<io::Error>| error.map(|error| error.kind());
            assert_eq!(kind(inspect::measure_runtime().err()), denied);
            assert_eq!(kind(entry.translated().err()), denied);
            assert_eq!(kind(entry.native().err()), denied);

            // A descriptor still tells the rest.
            let info = entry.info()?;
            assert_eq!((info.id, info.target), (known.id, None));
            assert_eq!(info.maps, known.maps);
            Ok(())
        });
        unprivileged.join().map_err(|_| "a check failed")
    })??;
    writeln!(io::stdout(), "refusals without rights")?;
    Ok(())
}
