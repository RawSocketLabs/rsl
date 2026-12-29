//! Check that kernel programs receive the arguments of each event, and that
//! the macros' list of system calls describes the guest's kernel.

use std::ffi::CStr;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{Events, Object};
use rsl_ebpf::program::Hook;

use super::{Result, contracts, part};
use event::Seen;

mod event;

// The macro crate can export only macros, so this reads its source.
#[allow(dead_code)]
#[path = "../../../ebpf-macros/src/syscalls.rs"]
mod syscalls;

pub(super) fn run() -> Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "comparing the list of system calls with tracefs")?;
    table()?;
    writeln!(out, "reading event arguments and the memory behind them")?;
    part("arguments: values", arguments)?;
    writeln!(out, "watching a program start with execsnoop")?;
    execsnoop()
}

/// Argument names of a system call's entry event, or `None` if this kernel
/// does not have it.
fn traced(event: &str) -> Result<Option<Vec<String>>> {
    let path = format!("/sys/kernel/tracing/events/syscalls/sys_enter_{event}/format");
    let format = match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        format => format?,
    };
    let mut names = Vec::new();

    // Each argument is as wide as an address, and starts after a number of 32 bits.
    let (first, size) = if cfg!(target_pointer_width = "32") {
        (12, 4)
    } else {
        (16, 8)
    };
    for line in format.lines() {
        // Newer kernels append copies of strings after the arguments.
        let Some((declaration, layout)) = line
            .strip_prefix("\tfield:")
            .and_then(|field| field.split_once(';'))
        else {
            continue;
        };
        let name = declaration.rsplit([' ', '*']).next().unwrap_or_default();
        let common = declaration.starts_with("__data_loc") || name == "__syscall_nr";
        if common || layout.contains("size:1;") || name.starts_with("common_") {
            continue;
        }
        let slot = format!("\toffset:{};\tsize:{size};", first + size * names.len());
        if !layout.starts_with(&slot) {
            return Err(format!("{event}: {name} is not in slot {}", names.len()).into());
        }
        names.push(name.trim_start_matches('_').to_owned());
    }
    Ok(Some(names))
}

fn table() -> Result<()> {
    // The list has to match this release exactly on x86-64. Others can differ.
    let listed_machine = cfg!(target_arch = "x86_64");
    let release = fs::read_to_string("/proc/sys/kernel/osrelease")?;
    let described = listed_machine && release.starts_with("7.3.");
    let mut different = Vec::new();
    let mut missing = Vec::new();
    for (name, call) in syscalls::calls() {
        let Some(names) = traced(call.event)? else {
            // An older kernel or another configuration lacks some calls. A
            // renamed event must exist, or its translation is wrong. Newer
            // processors never had the oldest calls, such as `lstat`.
            if call.event != name && listed_machine {
                return Err(format!("{name} has no event {}", call.event).into());
            }
            missing.push(name);
            continue;
        };

        if names != call.arguments {
            let listed = call.arguments;
            different.push(format!("{name} has {names:?} and the list {listed:?}"));
        }
    }
    if !different.is_empty() {
        writeln!(io::stdout(), "different arguments: {different:#?}")?;
    }
    if !missing.is_empty() {
        writeln!(io::stdout(), "this kernel lacks {missing:?}")?;
    }
    if missing.len() > 60 || different.len() > if described { 0 } else { 20 } {
        return Err("the list does not describe this kernel".into());
    }
    Ok(())
}

/// Open a path that does not exist, bypassing the C library's own flags.
fn open(path: *const libc::c_char) {
    let mode = 0o1_640;

    // SAFETY: The kernel checks the pointer and reports a bad one.
    let status = unsafe { libc::syscall(libc::SYS_openat, -7, path, libc::O_CREAT, mode) };
    assert_eq!(status, -1);
}

/// The only event waiting, as its program, integers and text.
fn one(events: &mut Events<Seen>) -> Result<(u64, [i64; 4], String)> {
    let seen = events.read()?.ok_or("no event")?;
    assert!(events.read()?.is_none(), "more than one event");
    Ok((seen.program, seen.values, seen.text.to_string()))
}

fn arguments() -> Result<()> {
    let bytes = fs::read("/arguments.o")?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let mut app = Image::parse(&bytes)?
        .bind_for(&contracts::owner()?, &btf)?
        .load()?;
    let mut events: Events<Seen> = app.events("SEEN")?;
    let syscall = |event| Hook::TracePoint {
        category: "syscalls",
        event,
    };
    let creat = i64::from(libc::O_CREAT);
    let relative = c"relative/path";

    // One program at a time, so the calls below cause one event each.
    let link = syscall("sys_enter_openat").install(&mut app, "open")?;
    open(relative.as_ptr());
    let text = String::from("relative/path");
    assert_eq!(one(&mut events)?, (0, [-7, creat, 0o1_640, 0], text));

    // An address that cannot be read is an error and not a fault.
    open(std::ptr::without_provenance(1));
    let fault = i64::from(-libc::EFAULT);
    assert_eq!(
        one(&mut events)?,
        (0, [-7, creat, 0o1_640, fault], String::new())
    );

    // Longer text keeps its beginning and its final zero.
    open(c"0123456789012345678901234567890123456789".as_ptr());
    assert_eq!(one(&mut events)?.2, "0123456789012345678901234567890");
    drop(link);

    let link = syscall("sys_exit_openat").install(&mut app, "opened")?;
    open(relative.as_ptr());
    let error = i64::from(-libc::EBADF);
    assert_eq!(one(&mut events)?, (1, [error, 0, 0, 0], String::new()));
    drop(link);

    // With 32 bits, this call has another name and another structure.
    if cfg!(target_pointer_width = "64") {
        let link = syscall("sys_enter_nanosleep").install(&mut app, "sleep")?;
        let time = [0i64, 1_234];

        // SAFETY: The request is a live timespec and no remainder is wanted.
        let status = unsafe { libc::syscall(libc::SYS_nanosleep, time.as_ptr(), 0) };
        assert_eq!(status, 0);
        assert_eq!(one(&mut events)?, (2, [0, 1_234, 0, 0], String::new()));
        drop(link);
    }

    let link = syscall("sys_enter_execve").install(&mut app, "exec")?;
    exec(c"/missing/program", c"zeroth");
    assert_eq!(one(&mut events)?, (3, [0; 4], "zeroth".into()));
    drop(link);

    let link = Hook::BtfTracePoint("task_rename", &btf).install(&mut app, "rename")?;
    rename(c"renamed")?;
    assert_eq!(one(&mut events)?, (4, [0; 4], "renamed".into()));
    drop(link);
    rename(c"init")?;

    part("arguments: functions", || {
        functions(&mut app, &btf, &mut events)
    })
}

/// The arguments and the result of a function of the kernel.
fn functions(app: &mut Object, btf: &Btf<'_>, events: &mut Events<Seen>) -> Result<()> {
    let relative = c"relative/path";
    let creat = i64::from(libc::O_CREAT);
    let error = i64::from(-libc::EBADF);
    let link = Hook::Function("do_sys_openat2", btf).install(app, "inner")?;
    open(relative.as_ptr());
    let (program, [dfd, flags, mode, resolve], name) = one(events)?;
    assert_eq!((program, dfd, &*name), (5, -7, "relative/path"));

    // Linux adds O_LARGEFILE on the way in.
    assert_eq!((flags & creat, mode, resolve), (creat, 0o1_640, 0));
    drop(link);

    let link = Hook::Function("do_sys_openat2", btf).install(app, "left")?;
    open(relative.as_ptr());
    assert_eq!(one(events)?, (6, [-7, error, 0, 0], String::new()));
    drop(link);
    open(relative.as_ptr());
    assert!(events.read()?.is_none());
    Ok(())
}

/// Try to run a program that does not exist, which returns.
fn exec(path: &CStr, name: &CStr) {
    let argv = [name.as_ptr(), std::ptr::null()];

    // SAFETY: Both strings and the terminated list outlive the call.
    let status = unsafe {
        let none = std::ptr::null::<*const libc::c_char>();
        libc::syscall(libc::SYS_execve, path.as_ptr(), argv.as_ptr(), none)
    };
    assert_eq!(status, -1);
}

fn rename(name: &CStr) -> Result<()> {
    // SAFETY: The name is a terminated string that outlives the call.
    let status = unsafe { libc::prctl(libc::PR_SET_NAME, name.as_ptr()) };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error().into())
    }
}

/// Run the example as a user would and compare its one line of output.
fn execsnoop() -> Result<()> {
    rename(c"init")?;
    let mut observer = Command::new("/execsnoop")
        .args(["/execsnoop.o", "1"])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut lines = BufReader::new(observer.stdout.take().ok_or("no output")?).lines();

    // The heading appears once the program is attached.
    lines.next().ok_or("execsnoop did not start")??;
    let mut started = Command::new("/latency").stderr(Stdio::null()).spawn()?;
    started.wait()?;
    let line = lines.next().ok_or("execsnoop saw nothing")??;
    writeln!(io::stdout(), "{line}")?;
    assert_eq!(
        line,
        format!("{:<8} \"init\" \"/latency\"", started.id()),
        "unexpected line"
    );
    let status = observer.wait()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("execsnoop exited with {status}").into())
    }
}
