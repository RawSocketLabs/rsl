//! Load the object `token` in a user namespace that the host gave some
//! permissions, as a container manager does.

use std::env;
use std::ffi::CStr;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, UdpSocket};
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::process::{Child, Command, Stdio};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Image, Prepared};
use rsl_ebpf::loader::{Error, ModuleTypes, Storage, Token, Update, take};
use rsl_ebpf::program::{Hook, ProgramError, XdpMode};
use rsl_ebpf::uapi::{AttachType, Command as Call, MapType, ProgramType};

use super::helpers::App;
use super::packets::enable;
use super::structures::{connect, window};
use super::{Result, jumps, modules, part};

/// Argument that makes this program the process in the namespace.
pub(super) const CONTAINER: &str = "container";

const BPFFS: &str = "/sys/fs/bpf";

/// What the host allows, as the options of the mount.
const ALLOWED: [(&CStr, &CStr); 4] = [
    (
        c"delegate_cmds",
        c"map_create:prog_load:btf_load:btf_get_fd_by_id",
    ),
    (c"delegate_maps", c"any"),
    (c"delegate_progs", c"xdp:struct_ops:kprobe:syscall"),
    (c"delegate_attachs", c"any"),
];

const SET_STRING: libc::c_uint = 1;
const CREATE: libc::c_uint = 6;

/// Take the result of a system call that opens a file.
fn opened(what: &str, status: libc::c_long) -> Result<OwnedFd> {
    let fd = RawFd::try_from(status)?;
    if fd < 0 {
        return Err(format!("{what}: {}", io::Error::last_os_error()).into());
    }

    // SAFETY: The call returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn succeeded(what: &str, status: libc::c_long) -> Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{what}: {}", io::Error::last_os_error()).into())
    }
}

/// The host: start the container, and make a BPF file system without
/// permissions and one with some.
pub(super) fn run() -> Result<()> {
    let error = Token::create(BPFFS).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported, "{error}");
    let error = Token::create("/proc").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");

    let mut child = Command::new(env::current_exe()?)
        .arg(CONTAINER)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let served = serve(&mut child);
    if served.is_err() {
        child.kill()?;
    }
    let status = child.wait()?;
    served?;
    if !status.success() {
        return Err(format!("the container ended with {status}").into());
    }
    Ok(())
}

fn serve(child: &mut Child) -> Result<()> {
    let id = child.id();
    let mut to = child.stdin.take().ok_or("no input")?;
    let mut from = BufReader::new(child.stdout.take().ok_or("no output")?);
    let mut line = String::new();

    // The container has its own namespaces now.
    from.read_line(&mut line)?;
    assert_eq!(line, "ready\n");
    fs::write(format!("/proc/{id}/setgroups"), "deny")?;
    fs::write(format!("/proc/{id}/uid_map"), "0 0 1")?;
    fs::write(format!("/proc/{id}/gid_map"), "0 0 1")?;
    writeln!(to, "mapped")?;

    line.clear();
    from.read_line(&mut line)?;

    // SAFETY: The call takes only numbers.
    let process = opened("pidfd", unsafe {
        libc::syscall(libc::SYS_pidfd_open, id, 0)
    })?;
    let contexts = line.split_whitespace().map(|number| {
        let (process, number) = (process.as_raw_fd(), number.parse::<RawFd>()?);

        // SAFETY: The call takes only numbers, and the child waits meanwhile.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_getfd, process, number, 0) };
        opened("descriptor of the container", fd)
    });
    let contexts = contexts.collect::<Result<Vec<_>>>()?;
    let [closed, context] = &contexts[..] else {
        return Err(format!("unexpected descriptors {line}").into());
    };
    create(closed)?;
    for (name, value) in ALLOWED {
        // SAFETY: Both strings are static and end with zero.
        let status = unsafe {
            let (fd, name, value) = (context.as_raw_fd(), name.as_ptr(), value.as_ptr());
            libc::syscall(libc::SYS_fsconfig, fd, SET_STRING, name, value, 0)
        };
        succeeded(&format!("setting {name:?}"), status)?;
    }
    create(context)?;

    // Only the host can list the modules.
    let modules = modules::open()?.unwrap_or_default();
    let numbers: Vec<_> = modules
        .iter()
        .map(|module| module.id().to_string())
        .collect();
    writeln!(to, "allowed {}", numbers.join(" "))?;

    let mut rest = String::new();
    from.read_to_string(&mut rest)?;
    write!(io::stdout(), "{rest}")?;
    Ok(())
}

/// Make the file system that a context describes.
fn create(context: &OwnedFd) -> Result<()> {
    let none = std::ptr::null::<u8>();

    // SAFETY: This command takes no name and no value.
    let status = unsafe {
        let fd = context.as_raw_fd();
        libc::syscall(libc::SYS_fsconfig, fd, CREATE, none, none, 0)
    };
    succeeded("creating the file system", status)
}

fn context() -> Result<OwnedFd> {
    // SAFETY: The name is static and ends with zero.
    let fd = unsafe { libc::syscall(libc::SYS_fsopen, c"bpf".as_ptr(), 1) };
    opened("opening a file system", fd)
}

/// Put the file system of a context at the usual place.
fn mount(context: &OwnedFd) -> Result<()> {
    const EMPTY_PATH: libc::c_uint = 4;

    // SAFETY: The descriptors and the static strings are live.
    unsafe {
        let fd = context.as_raw_fd();
        let mount = opened("mounting", libc::syscall(libc::SYS_fsmount, fd, 1, 0))?;
        let (fd, here, to) = (mount.as_raw_fd(), c"".as_ptr(), c"/sys/fs/bpf".as_ptr());
        let status = libc::syscall(
            libc::SYS_move_mount,
            fd,
            here,
            libc::AT_FDCWD,
            to,
            EMPTY_PATH,
        );
        succeeded("placing the mount", status)
    }
}

/// The process in the namespace.
pub(super) fn container() -> Result<()> {
    if env::var("RSL_EBPF_GUEST").as_deref() != Ok("1") {
        return Err("this runs only in the RSL eBPF guest".into());
    }

    // SAFETY: This process has one thread and gives up its own namespaces.
    let status =
        unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS | libc::CLONE_NEWNET) };
    succeeded("leaving the namespaces of the host", status.into())?;
    let mut line = String::new();
    writeln!(io::stdout(), "ready")?;
    io::stdin().read_line(&mut line)?;
    let (closed, allowed) = (context()?, context()?);

    // Only the host can make one, even without permissions.
    assert!(create(&context()?).is_err());
    writeln!(
        io::stdout(),
        "{} {}",
        closed.as_raw_fd(),
        allowed.as_raw_fd()
    )?;
    io::stdin().read_line(&mut line)?;
    let numbers = line
        .strip_prefix("mapped\nallowed ")
        .ok_or("unexpected answer of the host")?
        .split_whitespace()
        .map(str::parse)
        .collect::<std::result::Result<Vec<NonZeroU32>, _>>()?;

    // The one of the host belongs to another user namespace.
    let error = Token::create(BPFFS).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
    mount(&closed)?;
    let error = Token::create(BPFFS).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
    mount(&allowed)?;
    let token = Token::create(BPFFS)?;
    permissions(&token)?;

    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let kernel = Btf::parse(&kernel)?;
    let object = fs::read("/token.o")?;
    let image = Image::parse(&object)?;
    let mut plan = image.bind_for(&Globals::default(), &kernel)?;
    assert!(refused(&plan), "loading needs the token");
    for (map, name) in [
        ("SESSIONS", "sessions"),
        ("THREADS", "threads"),
        ("JOBS", "jobs"),
    ] {
        plan.map_pin_path(map, format!("{BPFFS}/{name}"))?;
    }
    let mut app = App::load("token", plan.token(token.clone()))?;
    packets(&mut app)?;
    part("tokens: congestion", || congestion(&mut app, &kernel))?;
    part("tokens: probes", || probes(&mut app))?;
    app.object.inner_map("SHARDS")?;
    not_allowed(&mut app)?;

    // The second load asks Linux for the types of the pinned maps.
    drop(app);
    let mut again = App::load("token", &plan)?;
    part("tokens: session", || count(&mut again, "session", 2))?;
    let threads: Storage<u64> = take(&mut again.object, "THREADS")?;
    let process = this_process()?;
    threads.set(&process, &5, Update::Any)?;
    assert_eq!(threads.get(&process)?, 5);
    writeln!(io::stdout(), "pinned maps with a token")?;
    if !numbers.is_empty() {
        functions(&kernel, &numbers, &token)?;
    }
    jumps::check(Some(token))?;
    writeln!(io::stdout(), "programs that a process runs with a token")?;
    Ok(())
}

/// Call the functions of modules. The host told which types are theirs.
fn functions(kernel: &Btf<'_>, numbers: &[NonZeroU32], token: &Token) -> Result<()> {
    let error = ModuleTypes::open("nf_conntrack").err().ok_or("listed")?;
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
    let error = ModuleTypes::open_by_id(NonZeroU32::MAX, token);
    let error = error.err().ok_or("found")?;
    assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");

    // The types of the kernel image are the first.
    let image = NonZeroU32::MIN;
    let error = ModuleTypes::open_by_id(image, token).err().ok_or("image")?;
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
    let opened = numbers
        .iter()
        .map(|&id| ModuleTypes::open_by_id(id, token))
        .collect::<io::Result<Vec<_>>>()?;
    let programs = [(1, "frame"), (2, "flow")];
    modules::load(kernel, &opened, Some(token.clone()), &programs)?;
    writeln!(io::stdout(), "functions of modules with a token")?;
    Ok(())
}

fn this_process() -> Result<OwnedFd> {
    // SAFETY: The call takes only numbers.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, std::process::id(), 0) };
    opened("pidfd", fd)
}

fn refused(plan: &Prepared<'_>) -> bool {
    let error = match plan.load() {
        Err(Error::Btf(rejection)) => rejection.source,
        Err(Error::Map { source, .. }) => source.source,
        _ => return false,
    };
    error.kind() == io::ErrorKind::PermissionDenied
}

fn permissions(token: &Token) -> Result<()> {
    let allowed = token.permissions()?;
    assert!(allowed.command(Call::ProgLoad));
    assert!(!allowed.command(Call::LinkCreate));
    assert!(allowed.map(MapType::Hash));
    assert!(allowed.program(ProgramType::Xdp, AttachType::Xdp));
    assert!(!allowed.program(ProgramType::RawTracePoint, AttachType::CgroupInetIngress));

    // As if it came from another process.
    let copy = Token::try_from(token.as_fd().try_clone_to_owned()?)?;
    assert_eq!(copy.permissions()?, allowed);
    let other = Token::try_from(OwnedFd::from(File::open("/token.o")?));
    assert_eq!(other.unwrap_err().kind(), io::ErrorKind::InvalidData);
    writeln!(io::stdout(), "permissions of a token")?;
    Ok(())
}

fn packets(app: &mut App) -> Result<()> {
    count(app, "count", 0)?;
    writeln!(io::stdout(), "XDP with a token")?;
    Ok(())
}

/// Attach a program and send it one packet.
fn count(app: &mut App, name: &str, slot: u32) -> Result<()> {
    let loopback = enable(c"lo")?;
    let link = app.install(Hook::Xdp(loopback, XdpMode::Generic), name)?;
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.send_to(b"hello", socket.local_addr()?)?;
    socket.recv(&mut [0; 8])?;
    assert_eq!((app.notes.count(slot)?, app.notes.value(slot)?), (1, 1));
    drop(link);
    Ok(())
}

fn congestion(app: &mut App, kernel: &Btf<'_>) -> Result<()> {
    let link = app.object.struct_ops("FIXED", kernel)?.attach()?;
    window(&mut connect("rsl_token")?)?;
    assert!(app.notes.count(1)? > 0);
    drop(link);
    writeln!(io::stdout(), "TCP congestion control with a token")?;
    Ok(())
}

/// A link follows the token of the program. A perf event does not know it.
fn probes(app: &mut App) -> Result<()> {
    const FUNCTION: &str = system_call!("getppid");
    let link = app.install(Hook::KProbes(&[FUNCTION]), "probes")?;

    // SAFETY: The call takes nothing and cannot fail.
    unsafe { libc::syscall(libc::SYS_getppid) };
    assert_eq!(app.notes.count(3)?, 1);
    drop(link);

    let hook = Hook::KProbe(FUNCTION);
    hook.load(app.object.program_mut("probe").ok_or("missing program")?)?;
    let refused = hook.attach(app.object.program("probe").ok_or("missing program")?);
    let Err(ProgramError::Io(error)) = refused else {
        return Err("a perf event opened without a capability of the host".into());
    };
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    writeln!(io::stdout(), "kernel probes with a token")?;
    Ok(())
}

/// Linux ignores the token for a kind that it does not allow.
fn not_allowed(app: &mut App) -> Result<()> {
    let program = app
        .object
        .program_mut("everywhere")
        .ok_or("missing program")?;
    let Err(ProgramError::Verify { source, .. }) = program.load() else {
        return Err("a program that the host does not allow was loaded".into());
    };
    assert_eq!(source.source.kind(), io::ErrorKind::PermissionDenied);
    writeln!(io::stdout(), "a kind that the host does not allow")?;
    Ok(())
}
