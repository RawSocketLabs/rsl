//! Install every kind of function, security and iterator program, one at a
//! time, and check what each sees or changes.

use std::ffi::CStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::UdpSocket;
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::thread::sleep;
use std::time::Duration;

use rsl_ebpf::btf::Btf;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{HashMap, ModuleTypes, Object, PerCpuCounters, counter, take};
use rsl_ebpf::program::{AttachOptions, Hook, Link, ProbeFile, ProgramError, Walk};

use super::{Result, contracts, packets::cgroups, part};

/// Functions that the kernel calls when a tracing program is run.
const TESTS: [&str; 2] = ["bpf_fentry_test1", "bpf_fentry_test2"];

/// What the programs noted.
pub(super) struct Notes {
    calls: PerCpuCounters,
    last: HashMap<[u8; 4], [u8; 8]>,
}

impl Notes {
    pub(super) fn take(app: &mut Object) -> Result<Self> {
        Ok(Self {
            calls: take(app, "CALLS")?,
            last: take(app, "LAST")?,
        })
    }

    pub(super) fn count(&self, slot: u32) -> Result<u64> {
        Ok(counter(&self.calls, slot)?)
    }

    pub(super) fn value(&self, slot: u32) -> Result<u64> {
        Ok(u64::from_ne_bytes(self.last.get(&slot.to_ne_bytes())?))
    }
}

/// One attachment and what a single trigger has to leave behind.
struct Case<'a> {
    program: &'a str,
    slot: u32,
    hook: Hook<'a>,
    options: AttachOptions<'a>,
    calls: u64,
    value: u64,
}

fn case<'a>(program: &'a str, slot: u32, hook: Hook<'a>, calls: u64) -> Case<'a> {
    Case {
        program,
        slot,
        hook,
        options: AttachOptions::new(),
        calls,
        value: 0,
    }
}

impl<'a> Case<'a> {
    /// Attach with a cookie that the program notes.
    fn cookie(mut self, cookie: u64) -> Self {
        self.options = AttachOptions::new().cookie(cookie);
        self.value = cookie;
        self
    }

    /// Attach with a cookie for each target. The last one is noted last.
    fn cookies(mut self, cookies: &'a [u64], last: u64) -> Self {
        self.options = AttachOptions::new().cookies(cookies);
        self.value = last;
        self
    }

    fn notes(mut self, value: u64) -> Self {
        self.value = value;
        self
    }

    fn check(
        self,
        app: &mut Object,
        notes: &Notes,
        trigger: impl Fn() -> Result<()>,
    ) -> Result<()> {
        let Self { program, slot, .. } = self;
        let link = self
            .hook
            .install_with(app, program, &self.options)
            .map_err(|error| format!("installing {program}: {error}"))?;
        let kind = link.kind()?;
        trigger()?;
        let seen = (notes.count(slot)?, notes.value(slot).unwrap_or(u64::MAX));
        if seen != (self.calls, self.value) {
            let expected = (self.calls, self.value);
            return Err(format!("{program} noted {seen:?}, expected {expected:?}").into());
        }
        drop(link);
        trigger()?;
        assert_eq!(notes.count(slot)?, self.calls, "{program} after detach");
        writeln!(io::stdout(), "{program} {kind:?} calls={}", self.calls)?;
        Ok(())
    }
}

/// Can Linux attach one tracing program to many functions? This depends on the
/// processor: 7.3 and 7.4 can on x86-64 only.
pub(super) fn joint_trampolines() -> Result<bool> {
    let known = fs::read_to_string("/proc/kallsyms")?.contains(" bpf_trampoline_multi_attach\n");
    if !known {
        if cfg!(target_arch = "x86_64") {
            return Err("this kernel lost its joint trampolines".into());
        }
        writeln!(
            io::stdout(),
            "not tested without joint trampolines: fentry_multi, fexit_multi, fsession_multi"
        )?;
    }
    Ok(known)
}

/// Where `/proc/kallsyms` says that these kernel functions are.
fn addresses(names: &[&str]) -> Result<Vec<u64>> {
    let symbols = fs::read_to_string("/proc/kallsyms")?;
    let address = |name: &&str| -> Result<u64> {
        let line = symbols.lines().find(|line| {
            let mut words = line.split_whitespace().skip(2);
            words.next() == Some(name) && words.next().is_none()
        });
        let digits = line.and_then(|line| line.split(' ').next());
        Ok(u64::from_str_radix(digits.ok_or("missing function")?, 16)?)
    };
    names.iter().map(address).collect()
}

/// Run a loaded program on nothing, for its side effects in the kernel.
fn poke(app: &Object, name: &str) -> Result<u32> {
    let program = app.program(name).ok_or("missing program")?;
    Ok(program.fd()?.run(&mut [])?)
}

fn getpid() -> Result<()> {
    // SAFETY: getpid takes no arguments.
    if unsafe { libc::syscall(libc::SYS_getpid) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

fn load(plan: &rsl_ebpf::image::Prepared<'_>) -> Result<(Object, Notes)> {
    let mut app = plan.load()?;
    let notes = Notes::take(&mut app)?;
    Ok((app, notes))
}

pub(super) fn run() -> Result<()> {
    cgroups()?;
    let bytes = fs::read("/functions.o")?;
    let image = Image::parse(&bytes)?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let plan = image.bind_for(&contracts::owner()?, &btf)?;

    let (mut other, _) = load(&plan)?;
    Hook::Function(TESTS[1], &btf).load(other.program_mut("trigger").ok_or("missing trigger")?)?;
    let (mut app, notes) = load(&plan)?;

    // Each test function runs once.
    let one = Hook::Function(TESTS[0], &btf);
    let many = Hook::Functions(&TESTS, &btf);
    let mut cases = vec![
        case("entry", 0, one, 1).cookie(77),
        case("session", 1, one, 2).notes(2),
        case("probes", 9, Hook::KProbes(&TESTS), 2).cookies(&[5, 6], 6),
        case("returns", 10, Hook::KProbes(&TESTS), 2).cookies(&[5, 6], 6),
        case("probe_session", 11, Hook::KProbes(&TESTS), 4),
        case("probe_entry_only", 12, Hook::KProbes(&TESTS), 2),
        case("probe", 23, Hook::KProbe(TESTS[0]), 1).cookie(78),
    ];
    if size_of::<usize>() == 8 {
        cases.extend([
            case("six", 40, Hook::KProbe("bpf_fentry_test6"), 1),
            case("sum", 41, Hook::KProbe("bpf_fentry_test6"), 1).notes(111),
        ]);
    } else {
        // Its first argument has 64 bits, which take two registers here.
        writeln!(io::stdout(), "not tested with 32 bits: six arguments")?;
    }
    if joint_trampolines()? {
        cases.extend([
            case("entries", 2, many, 2).cookies(&[5, 6], 6),
            case("exits", 3, many, 2),
            case("sessions", 4, many, 4),
        ]);
    }
    for case in cases {
        let name = format!("functions: {}", case.program);
        part(&name, || {
            case.check(&mut app, &notes, || poke(&other, "trigger").map(drop))
        })?;
    }

    // The same programs at an offset and at addresses, in an object that has
    // not loaded them.
    let (mut fresh, counted) = load(&plan)?;
    case("probe", 23, Hook::KProbeAt(TESTS[0], 0), 1)
        .cookie(80)
        .check(&mut fresh, &counted, || poke(&other, "trigger").map(drop))?;
    let addresses = addresses(&TESTS)?;
    let by_address = Hook::KProbeAddresses(&addresses);
    for case in [
        case("probes", 9, by_address, 2).cookies(&[5, 6], 6),
        case("returns", 10, by_address, 2).cookies(&[5, 6], 6),
        case("probe_session", 11, by_address, 4),
    ] {
        let name = format!("functions: {} by address", case.program);
        part(&name, || {
            case.check(&mut fresh, &counted, || poke(&other, "trigger").map(drop))
        })?;
    }

    for case in [
        case("raw", 18, Hook::RawTracePoint("sys_enter"), 1).cookie(79),
        case("typed", 19, Hook::BtfTracePoint("sys_enter", &btf), 1),
        case(
            "event",
            20,
            Hook::TracePoint {
                category: "syscalls",
                event: "sys_enter_getpid",
            },
            1,
        ),
    ] {
        let name = format!("functions: {}", case.program);
        part(&name, || case.check(&mut app, &notes, getpid))?;
    }
    part("functions: crash", || crash(&mut app, &notes, &btf))?;
    part("functions: application", || application(&mut app, &notes))?;
    part("functions: security", || security(&mut app, &notes, &btf))?;
    part("functions: iterator", || iterator(&mut app, &notes, &btf))?;
    part("functions: results", || results(&image, &btf))?;
    part("functions: direct", || direct(&mut app, &notes))?;
    part("functions: programs", || programs(&plan, &btf))?;
    part("functions: module", || module(&mut app, &notes, &btf))
}

#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn rsl_first(n: u64) -> u64 {
    std::hint::black_box(n) + 1
}

#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn rsl_second(n: u64) -> u64 {
    std::hint::black_box(n) + 2
}

fn application(app: &mut Object, notes: &Notes) -> Result<()> {
    let file = ProbeFile::current()?;
    let both = [file.function("rsl_first")?, file.function("rsl_second")?];
    let call = || {
        assert_eq!(rsl_first(1) + rsl_second(1), 5);
        Ok(())
    };
    for case in [
        case("user_probes", 13, Hook::UProbes(&both), 2).cookies(&[5, 6], 6),
        case("user_returns", 14, Hook::UProbes(&both), 2).cookies(&[5, 6], 6),
        case("user_session", 15, Hook::UProbes(&both), 4).cookies(&[5, 6], 6),
        case("user_sleepable", 16, Hook::UProbe(&both[0]), 1).cookie(80),
    ] {
        case.check(app, notes, call)?;
    }
    Ok(())
}

/// Ask for the kernel that is kept for a crash, where there is none.
fn crash(app: &mut Object, notes: &Notes, btf: &Btf<'_>) -> Result<()> {
    if btf.function_id("crash_kexec").is_err() {
        writeln!(io::stdout(), "not tested on this kernel: crash_kexec")?;
        return Ok(());
    }
    assert_eq!(fs::read_to_string("/sys/kernel/kexec_crash_loaded")?, "0\n");
    case("crash", 44, Hook::BtfTracePoint("sys_enter", btf), 1).check(app, notes, getpid)
}

fn security(app: &mut Object, notes: &Notes, btf: &Btf<'_>) -> Result<()> {
    let link = Hook::Lsm("file_open", btf).install(app, "secure")?;
    let refused = File::open("/functions.o").map_err(|error| error.raw_os_error());
    drop(link);
    assert_eq!(refused.err(), Some(Some(libc::EACCES)));
    assert_eq!(notes.count(6)?, 1);
    File::open("/functions.o")?;

    let group = Path::new("/sys/fs/cgroup/secured");
    fs::create_dir(group)?;
    let directory = File::open(group)?;
    let hook = Hook::LsmCgroup("socket_bind", btf, directory.as_fd());
    let link = hook.install(app, "secure_group")?;

    // Only members are refused.
    UdpSocket::bind("127.0.0.1:0")?;
    fs::write(group.join("cgroup.procs"), b"0")?;
    let refused = UdpSocket::bind("127.0.0.1:0").map_err(|error| error.raw_os_error());
    drop(link);
    let allowed = UdpSocket::bind("127.0.0.1:0");
    fs::write("/sys/fs/cgroup/cgroup.procs", b"0")?;
    fs::remove_dir(group)?;
    assert_eq!(refused.err(), Some(Some(libc::EPERM)));
    allowed?;
    assert_eq!(notes.count(7)?, 1);
    writeln!(
        io::stdout(),
        "lsm and lsm_cgroup refused one operation each"
    )?;
    Ok(())
}

fn iterator(app: &mut Object, notes: &Notes, btf: &Btf<'_>) -> Result<()> {
    let read = |link: &Link| -> Result<u64> {
        let before = notes.count(8).unwrap_or(0);
        link.read()?.read_to_end(&mut Vec::new())?;
        Ok(notes.count(8)? - before)
    };
    let hook = Hook::Iterator("task", btf);
    let mine = AttachOptions::new().walk(Walk::Thread(NonZeroU32::MIN));
    let link = hook.install_with(app, "tasks", &mine)?;
    assert_eq!(read(&link)?, 1);
    drop(link);
    let link = hook.attach(app.program("tasks").ok_or("missing tasks")?)?;
    let all = read(&link)?;
    assert!(all > 10, "only {all} tasks");
    writeln!(io::stdout(), "iterator saw thread 1, then {all} tasks")?;
    Ok(())
}

/// Programs that change what the kernel does.
fn results(image: &Image<'_>, btf: &Btf<'_>) -> Result<()> {
    let run = |name: &str, function: &str, slot: u32, reply: u32| -> Result<(u32, u64)> {
        let mut globals = contracts::owner()?;
        globals.set("REPLY", reply)?;
        let (mut app, notes) = load(&image.bind_for(&globals, btf)?)?;
        let link = Hook::Function(function, btf).install(&mut app, name)?;
        let result = poke(&app, name)?;
        drop(link);
        Ok((result, notes.count(slot)?))
    };

    // The upper half counts side effects of the functions that really ran,
    // and the lower half adds their results.
    for (name, function, slot) in [
        ("modify", "bpf_modify_return_test", 5),
        ("modify_more", "bpf_modify_return_test2", 43),
    ] {
        let (kept, one) = run(name, function, slot, 0)?;
        let (changed, two) = run(name, function, slot, 100)?;
        assert_eq!((one, two), (1, 1), "{name}");
        assert_eq!(kept >> 16, (changed >> 16) + 1, "{kept:#x} {changed:#x}");
        assert!(changed & 0xffff >= 100, "{changed:#x}");
        writeln!(io::stdout(), "{name} kept {kept:#x}, changed {changed:#x}")?;
    }

    // A system call returns a `long`. An error in 32 bits is a large number.
    let duplicate = || {
        // SAFETY: Both calls take numbers, and the second gets a descriptor
        // that nothing else uses, or a number that Linux refuses.
        unsafe {
            let status = libc::syscall(libc::SYS_dup, 0);
            let error = io::Error::last_os_error().raw_os_error();
            libc::syscall(libc::SYS_close, status);
            (status, error)
        }
    };
    let (mut app, notes) = load(&image.bind_for(&contracts::owner()?, btf)?)?;

    // Without a prefix of its own for system calls, Linux describes this one
    // under the name of the function that converts the arguments.
    let dup = if cfg!(target_arch = "loongarch64") {
        "__se_sys_dup"
    } else {
        system_call!("dup")
    };
    let link = Hook::Function(dup, btf).install(&mut app, "denied")?;
    assert_eq!(duplicate(), (-1, Some(libc::EACCES)));
    assert_eq!(notes.count(42)?, 1);
    drop(link);
    assert!(duplicate().0 >= 0);
    writeln!(io::stdout(), "fmod_ret failed a system call")?;
    Ok(())
}

fn direct(app: &mut Object, notes: &Notes) -> Result<()> {
    let program = app.program_mut("double").ok_or("missing double")?;
    program.load()?;
    let mut context = [0u8; 16];
    context[..8].copy_from_slice(&21u64.to_ne_bytes());
    assert_eq!(program.fd()?.run(&mut context)?, 7);
    assert_eq!(context[8..], 42u64.to_ne_bytes());
    assert_eq!((notes.count(21)?, notes.value(21)?), (1, 21));

    // Too short for what the program reads.
    assert!(program.fd()?.run(&mut context[..8]).is_err());
    writeln!(io::stdout(), "syscall program doubled its input")?;
    Ok(())
}

/// Observe one BPF program with another.
fn programs(plan: &rsl_ebpf::image::Prepared<'_>, btf: &Btf<'_>) -> Result<()> {
    let (mut observed, theirs) = load(plan)?;
    let (mut app, notes) = load(plan)?;
    let link = Hook::Function(TESTS[0], btf).install(&mut observed, "entry")?;
    let entry = observed.program("entry").ok_or("missing entry")?.fd()?;
    let hook = Hook::BpfFunction {
        function: "entry",
        program: entry,
    };
    let watch = hook.install(&mut app, "elsewhere")?;
    poke(&observed, "entry")?;
    drop((watch, link));
    assert_eq!((theirs.count(0)?, notes.count(22)?), (1, 1));
    writeln!(io::stdout(), "one BPF program observed another")?;

    // The event's program changes the error of every test run after it.
    let _link = Hook::RawTracePoint("bpf_test_finish").install(&mut app, "finish")?;
    let Err(ProgramError::Io(error)) = entry.run(&mut []) else {
        return Err("the writable tracepoint changed nothing".into());
    };
    assert_eq!(error.raw_os_error(), Some(85));
    assert_eq!(notes.count(17)?, 1);
    writeln!(io::stdout(), "writable raw tracepoint replaced a result")?;
    Ok(())
}

/// Observe a function that belongs to a module, if the runner loaded one.
fn module(app: &mut Object, notes: &Notes, btf: &Btf<'_>) -> Result<()> {
    // Of linux/lirc.h.
    const SET_REC_MODE: libc::Ioctl = libc::_IOW::<u32>(b'i' as u32, 0x12);
    let module = match ModuleTypes::open("rc_loopback") {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            writeln!(
                io::stdout(),
                "not tested without rc-loopback: module functions"
            )?;
            return Ok(());
        }
        module => module?,
    };
    let types = module.parse(btf)?;
    let device = character_device("/sys/class/lirc/lirc0", c"/dev/lirc0")?;
    let set_carrier = || -> Result<()> {
        const SET_SEND_CARRIER: libc::Ioctl = libc::_IOW::<u32>(b'i' as u32, 0x13);
        let hertz = 38_000u32;

        // SAFETY: The request reads one word.
        if unsafe { libc::ioctl(device.as_raw_fd(), SET_SEND_CARRIER, &raw const hertz) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    };
    let hook = Hook::Function("loop_set_tx_carrier", &types);
    case("elsewhere", 22, hook, 1).check(app, notes, set_carrier)?;
    if joint_trampolines()? {
        let names = ["loop_set_tx_carrier", "loop_set_tx_duty_cycle"];
        let hook = Hook::Functions(&names, &types);
        case("module_entries", 25, hook, 1)
            .cookies(&[7, 8], 7)
            .check(app, notes, set_carrier)?;
    }

    let program = app.program_mut("pulses").ok_or("missing pulses")?;
    program.load()?;
    let decoder = program.fd()?.attach_infrared(device.try_clone()?)?;

    // The receiver tells keys to its other readers and to the input layer.
    let keys = polled("/dev/lirc0")?;
    let scancodes = 8u32;

    // SAFETY: The request reads one word.
    if unsafe { libc::ioctl(keys.as_raw_fd(), SET_REC_MODE, &raw const scancodes) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let event = fs::read_dir("/sys/class/input")?
        .filter_map(|entry| entry.ok()?.path().to_str().map(String::from))
        .find(|path| path.contains("/event") && under_receiver(path))
        .ok_or("the receiver has no input device")?;
    let input = character_device(&event, c"/dev/infrared")?;

    transmit(&device, [500, 600, 550])?;
    assert_eq!((notes.count(24)?, notes.value(24)?), (2, 550));
    reported(&keys, &input)?;
    decoder.detach()?;
    transmit(&device, [500, 600, 550])?;
    assert_eq!(notes.count(24)?, 2);
    writeln!(io::stdout(), "decoder saw two infrared pulses")?;
    Ok(())
}

/// Open a device so that a read without data fails instead of waiting.
fn polled(path: &str) -> io::Result<File> {
    let mut options = File::options();
    options
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK);
    options.open(path)
}

fn under_receiver(path: &str) -> bool {
    fs::canonicalize(path).is_ok_and(|path| path.to_string_lossy().contains("/rc/rc0/"))
}

/// Make and open the node of a character device, given its sysfs directory.
fn character_device(sysfs: &str, path: &CStr) -> Result<File> {
    let number = fs::read_to_string(format!("{sysfs}/dev"))?;
    let (major, minor) = number.trim().split_once(':').ok_or("bad device number")?;

    // SAFETY: The path is a live terminated string.
    let status = unsafe {
        let node = libc::makedev(major.parse()?, minor.parse()?);
        libc::mknod(path.as_ptr(), libc::S_IFCHR | 0o600, node)
    };
    if status != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(polled(path.to_str()?)?)
}

/// Read the keys and movements that a decoder reported.
fn reported(mut keys: &File, mut input: &File) -> Result<()> {
    // Two of `struct lirc_scancode`: flags are at byte 8, the protocol is at
    // byte 10 and the code at byte 16. Flag 1 is the toggle and 2 a repeat.
    let mut codes = [0; 48];
    assert_eq!(keys.read(&mut codes)?, codes.len());
    let nec = 9u16.to_ne_bytes();
    for (code, flags) in codes.chunks(24).zip([1u16, 3]) {
        assert_eq!(code[8..10], flags.to_ne_bytes());
        assert_eq!(code[10..12], nec);
        assert_eq!(code[16..], 0x1234u64.to_ne_bytes());
    }

    // In `struct input_event`, the kind is at byte 16. Kind 2 is a movement.
    let mut events = [0; 24 * 32];
    let bytes = input.read(&mut events)?;
    let moves = events[..bytes]
        .chunks(24)
        .filter(|event| event[16..18] == 2u16.to_ne_bytes())
        .map(|event| i32::from_ne_bytes([event[20], event[21], event[22], event[23]]))
        .collect::<Vec<_>>();
    assert_eq!(moves, [3, -4]);
    Ok(())
}

/// Send a pulse, a space and a pulse, and wait until they arrived.
fn transmit(mut device: &File, microseconds: [u32; 3]) -> Result<()> {
    device.write_all(&microseconds.map(u32::to_ne_bytes).concat())?;
    sleep(Duration::from_millis(50));
    Ok(())
}
