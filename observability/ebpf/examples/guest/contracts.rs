//! Live assertions against the guest's own kernel. A failure in init
//! prevents the runner's success marker even if QEMU exits with zero.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{self, Image, Prepared, ProgramSection};
use rsl_ebpf::inspect::{Expected, Observer, State, TracingProgram, probe_missed};
use rsl_ebpf::loader::{
    Array, Object, PerCpuCounters, ProgramTable, RingMap, Update, counter, pinned_map, take,
};
use rsl_ebpf::mapping;
use rsl_ebpf::program::{Hook, PinnedProbe, ProgramError, unload};
use rsl_ebpf::ring;

use super::{Result, page_size, part};

fn getpid_symbol(btf: &Btf<'_>) -> Result<&'static str> {
    for name in [
        "__x64_sys_getpid",
        "__arm64_sys_getpid",
        "__s390x_sys_getpid",
        "__riscv_sys_getpid",
        "sys_getpid",
        "__do_sys_getpid",
    ] {
        match btf.function_id(name) {
            Ok(_) => return Ok(name),
            Err(rsl_ebpf::btf::Error::Missing) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err("no supported getpid target in kernel BTF".into())
}
const TRACE: Hook<'static> = Hook::TracePoint {
    category: "syscalls",
    event: "sys_enter_getpid",
};

fn trigger() {
    // SAFETY: getpid takes no arguments and returns the current PID.
    unsafe { libc::syscall(libc::SYS_getpid) };
}

pub(super) fn owner() -> Result<Globals<'static>> {
    let mut globals = Globals::default();
    globals.set("OWNER", (1u64 << 32) | 1)?;
    Ok(globals)
}

/// Run one Rust program at a time so each measured count belongs to one link.
pub(super) fn rust_hooks() -> Result<()> {
    let bytes = fs::read("/hooks.o")?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let mut plan = Image::parse(&bytes)?.bind_for(&owner()?, &btf)?;
    let path = Path::new("/sys/fs/bpf/readonly_calls");
    plan.map_pin_path("CALLS", path)?;
    let function = getpid_symbol(&btf)?;
    let first = plan.load()?;
    let mut layout = plan.inventory().maps["CALLS"].layout;
    first.check_map("CALLS", layout)?;
    let mut app = plan.load()?;
    assert_eq!(
        first.map("CALLS").unwrap().id(),
        app.map("CALLS").unwrap().id()
    );
    app.check_map("CALLS", layout)?;
    layout.flags = 0;
    assert!(app.check_map("CALLS", layout).is_err());
    fs::remove_file(path)?;
    drop(first);
    let calls: PerCpuCounters = take(&mut app, "CALLS")?;
    writeln!(
        io::stdout(),
        "counting getpid via {function} and syscall events"
    )?;
    for (name, hook, slot) in [
        ("event", TRACE, 0),
        ("entry", Hook::Function(function, &btf), 1),
        ("exit", Hook::Function(function, &btf), 2),
        ("probe", Hook::KProbe(function), 3),
        ("returned", Hook::KProbe(function), 4),
        ("raw", Hook::RawTracePoint("sys_enter"), 5),
        ("typed", Hook::BtfTracePoint("sys_enter", &btf), 6),
    ] {
        let family = plan
            .inventory()
            .programs
            .get(name)
            .ok_or_else(|| ProgramError::Missing(name.into()))?;
        part(&format!("hooks: {name}"), || {
            let link = hook
                .install(&mut app, name)
                .map_err(|e| format!("installing {name} ({family:?}) failed with {e}"))?;
            trigger();
            let attached = counter(&calls, slot)?;
            drop(link);
            trigger();
            let detached = counter(&calls, slot)?;
            if (attached, detached) != (1, 1) {
                return Err(format!("{name} counted {attached} live and {detached} total").into());
            }
            writeln!(io::stdout(), "{family:?} {name} attached=1 after_detach=1")?;
            Ok(())
        })?;
    }
    Ok(())
}

pub(super) fn run() -> Result<()> {
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "checking all thirteen CO-RE operations against kernel BTF"
    )?;
    core_layout()?;
    writeln!(out, "checking disabled and non-matching thread filters")?;
    for path in ["/latency.o", "/paired.o"] {
        filters(&fs::read(path)?)?;
    }
    writeln!(out, "checking ring loss, replay and detach")?;
    rust_ring()?;
    rust_events()?;
    let bytes = fs::read("/native.o")?;
    let other = fs::read("/foreign.o")?;
    let image = Image::parse(&bytes)?;
    let foreign = Image::parse(&other)?;
    assert_eq!(image.inventory()?, foreign.inventory()?);
    assert!(matches!(
        foreign.bind(&owner()?),
        Err(image::Error::ByteOrder)
    ));
    let plan = image.bind(&owner()?)?;
    assert_eq!(plan.inventory().programs.len(), 11);
    assert_eq!(plan.inventory().maps.len(), 7);

    writeln!(out, "checking typed maps, mmap, pin reuse and rollback")?;
    maps(&image)?;
    writeln!(
        out,
        "checking verification, tail calls, callbacks and global data"
    )?;
    part("contracts: programs", || programs(&plan))?;
    writeln!(
        out,
        "checking kernel BTF targets and seven tracing families"
    )?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let function = getpid_symbol(&btf)?;
    writeln!(out, "resolved {function}")?;
    hooks(&plan, &btf, function)?;
    writeln!(
        out,
        "checking probe and tracing recovery after closing the original object"
    )?;
    part("contracts: a kept probe", || recover_probe(&plan, function))?;
    part("contracts: a kept function", || {
        recover_tracing(&plan, &btf, function)
    })?;
    writeln!(out, "kernel contracts passed")?;
    Ok(())
}

/// Compare compiler-emitted queries with individual codec lookups. Only
/// the test thread's syscall writes the results, after successful verification.
fn core_layout() -> Result<()> {
    use rsl_ebpf::btf::{EnumValue, PointerSize};

    let bytes = fs::read("/core.o")?;
    let image = Image::parse(&bytes)?;
    assert!(matches!(
        image.bind(&owner()?),
        Err(image::Error::Unsupported(_))
    ));
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?.with_pointer_size(PointerSize::Bits64);
    let plan = image.bind_for(&owner()?, &btf)?;
    let patches = plan
        .programs()
        .next()
        .ok_or("missing layout")?
        .1
        .core_relocations();
    let mut kinds = [false; 13];
    for patch in patches {
        kinds[patch.kind as usize] = true;
    }
    assert!(kinds.into_iter().all(std::convert::identity));
    assert_eq!(patches.iter().filter(|p| p.value.is_none()).count(), 1);
    let local = image.btf()?.ok_or("missing local BTF")?;
    let task = btf.unique_struct("task_struct")?;
    let pid = task.member("pid")?.integer::<i32>()?;
    let array = match btf
        .unique_enum("bpf_map_type")?
        .value("BPF_MAP_TYPE_ARRAY")?
    {
        EnumValue::Unsigned(n) => n,
        EnumValue::Signed(n) => u64::try_from(n)?,
    };
    let expected = [
        u64::from(pid.byte_offset()),
        4,
        1,
        1,
        32,
        32,
        u64::from(local.unique_struct("task_struct___local")?.id()),
        u64::from(task.id()),
        1,
        u64::from(task.size_bytes()),
        1,
        array,
        1,
        42,
    ];
    let mut app = plan.load()?;
    let values: Array<[u8; 112]> = take(&mut app, "VALUES")?;
    let link = TRACE.install(&mut app, "layout")?;
    trigger();
    drop(link);
    let result = values.get(0)?;
    for (slot, bytes) in result.chunks_exact(8).enumerate() {
        assert_eq!(
            u64::from_ne_bytes(bytes.try_into()?),
            expected[slot],
            "CO-RE slot {slot}"
        );
    }
    Ok(())
}

fn filters(bytes: &[u8]) -> Result<()> {
    let image = Image::parse(bytes)?;

    // Init is both TGID 1 and TID 1. Check each half independently
    // as well as the unpatched, disabled object.
    for other in [None, Some((1u64 << 32) | 2), Some((2u64 << 32) | 1)] {
        let mut globals = Globals::default();
        if let Some(id) = other {
            globals.set("OWNER", id)?;
        }
        let mut app = image.bind(&globals)?.load()?;
        let events: RingMap = take(&mut app, "EVENTS")?;
        let counts: PerCpuCounters = take(&mut app, "COUNTS")?;
        let enter = TRACE.install(&mut app, "enter")?;
        let exit = Hook::TracePoint {
            category: "syscalls",
            event: "sys_exit_getpid",
        }
        .install(&mut app, "leave")?;
        trigger();
        drop((enter, exit));
        assert!(!ring::pending(&events)?);
        assert_eq!(counter(&counts, 0)?, 0);
        assert_eq!(counter(&counts, 1)?, 0);
        if app.map("STARTS").is_some() {
            assert_eq!(counter(&counts, 2)?, 0);
        }
    }
    Ok(())
}

fn rust_ring() -> Result<()> {
    let bytes = fs::read("/latency.o")?;
    let image = Image::parse(&bytes)?;
    let mut plan = image.bind(&owner()?)?;
    plan.map_max_entries("EVENTS", 4096)?;
    let mut object = plan.load()?;
    assert!(take::<Array<[u8; 8]>>(&mut object, "EVENTS").is_err());
    let events: RingMap = take(&mut object, "EVENTS")?;
    let counts: PerCpuCounters = take(&mut object, "COUNTS")?;
    assert!(object.take_map("EVENTS").is_none());
    assert_eq!(u64::from(events.capacity()), page_size().max(4096));
    let link = TRACE.install(&mut object, "enter")?;
    drop(object);

    // SAFETY: The unpinned ring was created for this test. Only one
    // reader exists at a time, including across the simulated restart.
    let mut reader = unsafe { events.reader()? };
    let calls = u64::from(events.capacity() / 8);
    for _ in 0..calls {
        trigger();
    }
    let submitted = counter(&counts, 0)?;
    let dropped = counter(&counts, 1)?;
    assert!(submitted > 0 && dropped > 0);
    assert_eq!(submitted + dropped, calls);
    assert!(ring::pending(&events)?);
    let first = reader.read()?.ok_or("missing first record")?;
    let payload = first.data().to_owned();
    first.consume();
    assert_ne!(reader.position(), reader.published());
    reader.rewind();
    assert_eq!(reader.read()?.unwrap().data(), payload);
    reader.read()?.unwrap().consume();
    drop(reader);

    // SAFETY: The original reader was dropped with unpublished data.
    let mut reader = unsafe { events.reader()? };
    assert_eq!(reader.read()?.unwrap().data(), payload);
    let mut seen = 0;
    while let Some(record) = reader.read()? {
        seen += 1;
        record.consume();
    }
    assert_eq!(seen, submitted);
    reader.publish();
    assert!(!ring::pending(&events)?);
    trigger();
    reader
        .read()?
        .ok_or("did not resume after publication")?
        .consume();
    reader.publish();
    drop(link);
    trigger();
    assert!(reader.read()?.is_none());
    assert_eq!(counter(&counts, 0)?, submitted + 1);
    Ok(())
}

/// Read typed records without unsafe code, then attach the same object again.
fn rust_events() -> Result<()> {
    let bytes = fs::read("/paired.o")?;
    let mut plan = Image::parse(&bytes)?.bind(&owner()?)?;
    plan.map_max_entries("EVENTS", 4096)?;
    let mut object = plan.load()?;
    assert!(object.events::<u64>("STARTS").is_err());
    let mut events = object.events::<u64>("EVENTS")?;
    assert!(object.events::<u64>("EVENTS").is_err());
    assert!(!events.wait(Duration::ZERO)?);
    for _ in 0..2 {
        let enter = TRACE.install(&mut object, "enter")?;
        let leave = Hook::TracePoint {
            category: "syscalls",
            event: "sys_exit_getpid",
        }
        .install(&mut object, "leave")?;

        // The links keep both programs, which can now be verified again.
        object.unload();

        // Three times the records that fit. Each read makes room for one.
        for _ in 0..768 {
            trigger();
            assert!(events.wait(Duration::from_secs(1))?);
            assert!(events.read()?.is_some_and(|nanos| nanos > 0));
        }
        drop((enter, leave));
        trigger();
        assert!(events.read()?.is_none());
        assert!(!events.wait(Duration::ZERO)?);
    }
    let counts: PerCpuCounters = take(&mut object, "COUNTS")?;
    assert_eq!(counter(&counts, 0)?, 2 * 768);
    assert_eq!(counter(&counts, 1)?, 0);

    // Another process can open a pinned ring, so it needs unsafe code.
    let path = Path::new("/sys/fs/bpf/events");
    plan.map_pin_path("EVENTS", path)?;
    for _ in 0..2 {
        let mut object = plan.load()?;
        assert!(object.events::<u64>("EVENTS").is_err());
        assert!(object.map("EVENTS").is_some());
    }
    fs::remove_file(path)?;
    Ok(())
}

fn maps(image: &Image<'_>) -> Result<()> {
    let path = Path::new("/sys/fs/bpf/items");
    let mut plan = image.bind(&owner()?)?;
    plan.map_pin_path("ITEMS", path)?
        .map_max_entries("ITEMS", 16)?;
    let mut object = plan.load()?;
    let items = object.take_map("ITEMS").unwrap();
    let key = 2u32.to_ne_bytes();
    let value = 42u64.to_ne_bytes();
    assert!(!items.next_key(None, &mut [0; 4])?);
    items.update(&key, &value, Update::Insert)?;
    let other = 3u32.to_ne_bytes();
    items.update(&other, &value, Update::Insert)?;
    let mut first = [0; 4];
    let mut last = [0; 4];
    assert!(items.next_key(None, &mut [0; 3]).is_err());
    assert!(items.next_key(Some(&[0; 5]), &mut first).is_err());
    assert!(items.next_key(None, &mut first)?);
    assert!(items.next_key(Some(&first), &mut last)?);
    assert!(!items.next_key(Some(&last), &mut [0; 4])?);
    let mut keys = [first, last];
    keys.sort_unstable();
    assert_eq!(keys, [key, other]);
    items.delete(&other)?;
    assert!(items.update(&key, &value, Update::Insert).is_err());
    assert!(items.lookup(&key, &mut [0; 7]).is_err());
    assert!(items.lookup(&key[..3], &mut [0; 8]).is_err());
    let id = items.id();
    drop((object, items));
    let second = plan.load()?;
    let kept = second.map("ITEMS").unwrap();
    assert_eq!(kept.id(), id);
    let mut out = [0; 8];
    kept.lookup(&key, &mut out)?;
    assert_eq!(value, out);
    let mut expected = image.inventory()?.maps["ITEMS"].layout;
    second.check_map("ITEMS", expected)?;
    expected.kind = 2;
    assert!(second.check_map("ITEMS", expected).is_err());
    let typed = rsl_ebpf::loader::HashMap::<[u8; 4], [u8; 8]>::try_from(kept.clone())?;
    assert_eq!(typed.get(&key)?, value);
    assert_eq!(typed.next_key(None)?, Some(key));
    assert_eq!(typed.next_key(Some(&key))?, None);
    typed.update(&key, &0u64.to_ne_bytes(), Update::Replace)?;
    typed.delete(&key)?;
    assert!(rsl_ebpf::loader::HashMap::<[u8; 8], [u8; 4]>::try_from(kept.clone()).is_err());
    assert_eq!(
        kept.lookup(&key, &mut out).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert!(
        second
            .map(".rodata")
            .unwrap()
            .update(&0u32.to_ne_bytes(), &[0; 8], Update::Any)
            .is_err()
    );
    assert_eq!(second.map("LOCAL").unwrap().spec().layout.kind, 29);
    let values = second.map("VALUES").unwrap();
    assert!(values.next_key(None, &mut [0; 4]).is_err());
    assert!(mapping::Array::from_map(values, 15, 8).is_err());
    let mapped = mapping::Array::from_map(values, 16, 8)?;
    values.update(&key, &value, Update::Any)?;
    let page = mapped.read_only(2, 0..8)?;

    // SAFETY: The mapping spans one aligned u64 and no program or
    // concurrent process is writing the newly created private map.
    let actual = unsafe { u64::from_ne_bytes(page.as_ptr().cast::<[u8; 8]>().read_volatile()) };
    assert_eq!(actual, 42);
    plan.map_max_entries("ITEMS", 8)?;
    assert!(plan.load().is_err());
    assert_eq!(pinned_map(path)?.id(), id);
    fs::remove_file(path)?;

    plan.map_pin_path("SLOTS", "/sys/fs/bpf/absent/slots")?;
    assert!(plan.load().is_err());
    assert!(!path.try_exists()?);
    Ok(())
}

fn count(values: &Array<[u8; 8]>, index: u32) -> Result<u64> {
    Ok(u64::from_ne_bytes(values.get(index)?))
}

fn programs(plan: &Prepared<'_>) -> Result<()> {
    let mut object = plan.load()?;
    let slots: ProgramTable = take(&mut object, "SLOTS")?;
    let values: Array<[u8; 8]> = take(&mut object, "VALUES")?;
    let data: Array<[u8; 4]> = take(&mut object, ".data")?;
    let bss: Array<[u8; 4]> = take(&mut object, ".bss")?;
    assert_eq!(u32::from_ne_bytes(data.get(0)?), 7);
    assert_eq!(bss.get(0)?, [0; 4]);
    data.set(0, &9u32.to_ne_bytes())?;
    assert!(slots.program_id(2).is_err());
    assert!(matches!(
        Hook::KProbe("wrong_hook").install(&mut object, "dispatch"),
        Err(ProgramError::Mismatch)
    ));
    let invalid = TRACE.install(&mut object, "rejected");

    // The log quotes the source.
    let Err(ProgramError::Verify { source, .. }) = invalid else {
        return Err("Linux takes what it has to reject".into());
    };
    assert!(source.log.contains("contracts.bpf.c:"), "{}", source.log);
    let absent = Hook::TracePoint {
        category: "syscalls",
        event: "missing_event",
    };
    assert!(absent.install(&mut object, "dispatch").is_err());
    let dispatch = TRACE.install(&mut object, "dispatch")?;
    assert!(matches!(
        TRACE.install(&mut object, "dispatch"),
        Err(ProgramError::Loaded)
    ));
    trigger();
    assert_eq!(count(&values, 0)?, 1);
    let target = object.program_mut("target").unwrap();
    TRACE.load(target)?;
    let observation = Observer::new(target.fd()?)?;
    slots.set(0, target.fd()?)?;
    assert_eq!(slots.program_id(0)?, observation.stats()?.id);
    unload(target)?;
    assert!(target.fd().is_err());
    trigger();
    assert_eq!(count(&values, 0)?, 1);
    assert_eq!(count(&values, 1)?, 1);
    slots.clear(0)?;
    trigger();
    assert_eq!(count(&values, 0)?, 2);
    drop(dispatch);
    let callback = TRACE.install(&mut object, "callback")?;
    trigger();
    drop(callback);
    assert_eq!(count(&values, 2)?, 1);
    assert_eq!(u32::from_ne_bytes(bss.get(0)?), 15);
    Ok(())
}

fn hooks(plan: &Prepared<'_>, types: &Btf<'_>, function: &str) -> Result<()> {
    let mut object = plan.load()?;
    let values: Array<[u8; 8]> = take(&mut object, "VALUES")?;
    for (name, hook, index) in [
        ("at_entry", Hook::Function(function, types), 3),
        ("at_exit", Hook::Function(function, types), 4),
        ("at_probe", Hook::KProbe(function), 5),
        ("at_return", Hook::KProbe(function), 6),
        ("at_raw", Hook::RawTracePoint("sys_enter"), 7),
        ("at_typed", Hook::BtfTracePoint("sys_enter", types), 8),
    ] {
        part(&format!("contracts: {name}"), || {
            let link = hook.install(&mut object, name)?;
            let program = object.program(name).unwrap();
            let observer = Observer::new(program.fd()?)?;
            assert_eq!(link.program_id()?, observer.stats()?.id);
            trigger();
            drop(link);
            trigger();
            assert_eq!(count(&values, index)?, 1, "{name}");
            Ok(())
        })?;
    }
    Ok(())
}

fn recover_probe(plan: &Prepared<'_>, function: &str) -> Result<()> {
    let mut app = plan.load()?;
    let values: Array<[u8; 8]> = take(&mut app, "VALUES")?;
    let path = Path::new("/sys/fs/bpf/probe");
    let link = Path::new("/sys/fs/bpf/return_link");
    let program = app.program_mut("at_return").unwrap();
    Hook::KProbe(function).load(program)?;
    let fd = program.fd()?;
    let id = Observer::new(fd)?.stats()?.id;
    fd.pin(path)?;
    drop(app);
    let kind = ProgramSection::KRetProbe;
    assert!(PinnedProbe::open(path, kind, Some(id + 1))?.is_none());
    assert!(pinned_map(path).is_err());
    let probe = PinnedProbe::open(path, kind, Some(id))?.ok_or("missing probe pin")?;
    assert_eq!(Observer::new(probe.fd())?.stats()?.id, id);
    let installed = probe.attach(function)?;
    installed.pin(link)?;
    drop(installed);
    trigger();
    assert_eq!(count(&values, 6)?, 1);
    assert_eq!(probe_missed(link, id)?, Some(0));
    assert_eq!(probe_missed(link, id + 1)?, None);
    fs::remove_file(link)?;
    fs::remove_file(path)?;
    Ok(())
}

fn recover_tracing(plan: &Prepared<'_>, btf: &Btf<'_>, function: &str) -> Result<()> {
    let mut app: Object = plan.load()?;
    let values: Array<[u8; 8]> = take(&mut app, "VALUES")?;
    let path = Path::new("/sys/fs/bpf/tracing");
    let link = Path::new("/sys/fs/bpf/tracing_link");
    let installed = Hook::Function(function, btf).install(&mut app, "at_entry")?;
    let program = app.program("at_entry").unwrap().fd()?;
    let id = installed.program_id()?;
    program.pin(path)?;
    installed.pin(link)?;
    drop((installed, app));
    let target = Expected::Target(btf.function_id(function)?);
    assert!(TracingProgram::open(path, Expected::Program(id + 1))?.is_none());
    let checked = TracingProgram::open(path, target)?.ok_or("wrong target")?;
    assert!(matches!(checked.state(link)?, State::Attached));
    let observer = Observer::from_link(link)?;
    assert_eq!(observer.stats()?.id, id);
    fs::remove_file(link)?;
    let checked = TracingProgram::open(path, Expected::Program(id))?.ok_or("wrong program")?;
    let State::Missing(recovered) = checked.state(link)? else {
        return Err("stale link after removing pin".into());
    };
    recovered.reconnect(link, Instant::now() + Duration::from_secs(2))?;
    trigger();
    assert_eq!(count(&values, 3)?, 1);
    fs::remove_file(link)?;
    fs::remove_file(path)?;
    Ok(())
}
