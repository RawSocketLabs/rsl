//! PID 1 for the disposable, networkless test guest built by the runner.
//! This binary is never run by the host's ordinary test suite.
#![cfg_attr(target_arch = "mips64", feature(asm_experimental_arch))]

/// What the kernel puts before the name of a function that handles a system call.
macro_rules! system_call {
    ($name:literal) => {
        if cfg!(target_arch = "aarch64") {
            concat!("__arm64_sys_", $name)
        } else if cfg!(target_arch = "s390x") {
            concat!("__s390x_sys_", $name)
        } else if cfg!(target_arch = "riscv64") {
            concat!("__riscv_sys_", $name)
        } else if cfg!(not(target_arch = "x86_64")) {
            concat!("sys_", $name)
        } else {
            concat!("__x64_sys_", $name)
        }
    };
}

#[cfg(target_has_atomic = "64")]
mod arenas;
mod arguments;
mod attached;
mod batches;
mod branches;
#[cfg(target_has_atomic = "64")]
mod clang;
mod contracts;
mod drivers;
mod dynptrs;
mod extensions;
mod flows;
mod functions;
mod groups;
mod helpers;
mod inspect;
mod jumps;
mod kernel;
mod kfuncs;
mod latest;
mod ledger;
mod loading;
mod maps;
mod modules;
mod netlink;
mod network;
#[cfg(target_has_atomic = "64")]
mod objects;
mod offload;
mod packets;
mod profile;
mod raw;
mod recent;
mod replace;
mod resources;
mod schedulers;
mod signing;
mod structures;
mod timers;
mod tokens;
mod trials;
mod userspace;
mod verity;
mod walks;
mod watches;

use std::error::Error;
use std::ffi::CStr;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Command;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Is this one of the processors for which Linux has only some features?
const SMALL: bool = cfg!(any(
    target_arch = "arm",
    target_arch = "mips64",
    target_arch = "powerpc"
));

/// Did Linux refuse a program because it cannot do this on this processor?
/// On x86-64 and arm64 it can do everything that the guest tests.
fn unsupported(error: &dyn Error) -> bool {
    /// `ENOTSUPP`, which the C library has no name for, and the words of a
    /// Linux 7.3 that refuses every scheduler that dispatches, for a stack that
    /// only schedulers below others need.
    const REFUSED: [&str; 2] = ["os error 524", "Private stack not supported by jit"];

    /// What Linux says without callbacks, functions of its own that programs
    /// can call, trampolines, atomic loads and memory that is shared. RSL
    /// finds that the kernel then lacks functions, or schedulers.
    const MISSING: [&str; 10] = [
        "callbacks are not allowed in non-JITed programs",
        "JIT does not support",
        "does not support calling kernel function",
        "os error 95",
        "os error 122",
        "not supported by jit",
        "the target kernel has no ",
        "BTF name not found",
        // An iterator on a big-endian processor with addresses of 32 bits.
        "size 4 must be 8",
        "mixing of tail_calls and bpf-to-bpf calls is not supported",
    ];
    let known = cfg!(any(target_arch = "x86_64", target_arch = "aarch64"));
    let mut cause = Some(error);
    let mut refused = false;
    while let Some(error) = cause {
        let text = error.to_string();
        refused |= REFUSED.iter().any(|reason| text.contains(reason));
        refused |= SMALL && MISSING.iter().any(|reason| text.contains(reason));
        cause = error.source();
    }
    !known && refused
}

/// Tests that Linux 7.3 and 7.4 let start on 32-bit PowerPC and then run
/// wrongly: a function that is not inlined, such as a callback, gets half of
/// its first argument, and Linux gives programs a wrong CPU and task. It also
/// drops a copy of 32 bits between registers if the copy is then used as 64
/// bits, as for the argument of a helper.
///
/// With addresses of 32 bits, Linux writes the maps of an array of maps 4 bytes
/// apart and looks for them 8 bytes apart, so only the first is found.
///
/// On 32-bit ARM, an atomic change of 64 bits stops the kernel if the value is
/// not at a multiple of 8. Linux places the values of prefix maps, and of
/// others that grow, only at multiples of 4 there.
const WRONG: &[&str] = if cfg!(target_arch = "powerpc") {
    &[
        "helpers: direct",
        "helpers: signals",
        "helpers: routes",
        "latency: /latency.o",
        "arguments: values",
        "contracts: at_probe",
        "contracts: at_return",
        "contracts: at_raw",
        "contracts: at_typed",
        "contracts: a kept probe",
        "maps: nested",
        "maps: visits",
        "maps: visits_places",
        "timers: delays",
        "timers: inner",
        "loading: tests",
        "loading: functions",
        "raw: system",
        "trials: places",
    ]
} else if cfg!(target_arch = "arm") {
    &["maps: nested", "maps: prefixes"]
} else {
    &[]
};

/// Run one part of a test. Name it instead if this processor cannot do it.
fn part(name: &str, run: impl FnOnce() -> Result<()>) -> Result<()> {
    if WRONG.contains(&name) {
        writeln!(io::stdout(), "not tested, as Linux is wrong here: {name}")?;
        return Ok(());
    }
    match run() {
        Err(error) if SMALL && unsupported(&*error) => {
            let reason = error.to_string();
            let reason = reason.lines().next().unwrap_or_default();
            writeln!(
                io::stdout(),
                "not tested on this processor: {name}: {reason}"
            )?;
            Ok(())
        }
        done => done.map_err(|error| format!("{name}: {error:?}").into()),
    }
}

/// Whether this machine can have only one CPU.
fn alone() -> Result<bool> {
    Ok(fs::read_to_string("/sys/devices/system/cpu/possible")?.trim() == "0")
}

/// Whether the kernel has this module, loaded or built in. One of the latter
/// has a folder only if it has parameters, but always names its functions.
fn present(module: &str) -> Result<bool> {
    let prefix = match module {
        "netdevsim" => "nsim",
        "sch_ingress" => "ingress",
        "cls_matchall" => "mall",
        name => name,
    };
    let named = |line: String| {
        let mut words = line.split_ascii_whitespace();
        let rest = words.nth(2).and_then(|name| name.strip_prefix(prefix));
        rest.is_some_and(|rest| rest.starts_with('_')) && words.next().is_none()
    };
    Ok(Path::new("/sys/module").join(module).try_exists()?
        || BufReader::new(File::open("/proc/kallsyms")?)
            .lines()
            .map_while(io::Result::ok)
            .any(named))
}

/// Let Linux translate programs for the processor. Some leave that to the
/// administrator, and then refuse all programs with callbacks.
fn translate() -> Result<()> {
    let path = "/proc/sys/net/core/bpf_jit_enable";
    if fs::read_to_string(path).is_ok_and(|state| state.trim() == "0") {
        fs::write(path, "1")?;
    }
    Ok(())
}

/// Bytes in a page of this machine.
fn page_size() -> u64 {
    // SAFETY: This call has no conditions.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    size.try_into()
        .expect("invariant: Linux knows its page size")
}

/// The number of a cgroup. That of its directory is only the low half on a
/// 32-bit processor.
fn group_id(group: &File) -> io::Result<u64> {
    #[repr(C)]
    struct Handle {
        /// Length of `id`.
        bytes: libc::c_uint,

        /// Kind of the handle, which Linux writes.
        kind: libc::c_int,

        /// What cgroups have as their handle.
        id: u64,
    }
    let mut handle = Handle {
        bytes: 8,
        kind: 0,
        id: 0,
    };
    let mut mount: libc::c_int = 0;

    // SAFETY: The descriptor and the path are live, Linux writes at most this
    // many bytes behind the first two members, and one int.
    let status = unsafe {
        libc::syscall(
            libc::SYS_name_to_handle_at,
            group.as_raw_fd(),
            c"".as_ptr(),
            &raw mut handle,
            &raw mut mount,
            libc::AT_EMPTY_PATH,
        )
    };
    if status == 0 {
        Ok(handle.id)
    } else {
        Err(io::Error::last_os_error())
    }
}

fn mount(kind: &CStr, path: &CStr) -> Result<()> {
    let devices = if kind == c"devtmpfs" {
        0
    } else {
        libc::MS_NODEV
    };

    // SAFETY: All strings are terminated and live through mount. These
    // pseudo filesystems need no additional data argument.
    let status = unsafe {
        libc::mount(
            kind.as_ptr(),
            path.as_ptr(),
            kind.as_ptr(),
            libc::MS_NOSUID | devices | libc::MS_NOEXEC,
            std::ptr::null(),
        )
    };
    if status != 0 {
        return Err(format!(
            "mounting {path:?} failed with {}",
            io::Error::last_os_error()
        )
        .into());
    }
    Ok(())
}

/// Load the kernel modules that the runner was given, in order.
fn modules() -> Result<()> {
    for index in 0.. {
        let path = format!("/module{index}.ko");
        let module = match File::open(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            module => module?,
        };

        // SAFETY: Guest PID 1, trusted input explicitly supplied to the
        // runner, a live file descriptor and an empty parameter string.
        // Zero flags preserve the guest kernel's normal module checks.
        let status =
            unsafe { libc::syscall(libc::SYS_finit_module, module.as_raw_fd(), c"".as_ptr(), 0) };
        if status != 0 {
            return Err(format!("loading {path}: {}", io::Error::last_os_error()).into());
        }
    }
    Ok(())
}

/// Stand in for a test whose host half shares 64-bit atomics with programs.
#[cfg(not(target_has_atomic = "64"))]
fn narrow() -> Result<()> {
    Ok(writeln!(
        io::stdout(),
        "not tested without 64-bit atomics in this process"
    )?)
}

/// Run the tests whose objects the runner was given. Was it only one of them?
fn tests() -> Result<bool> {
    for (object, run) in [
        ("/functions.o", functions::run as fn() -> Result<()>),
        ("/groups.o", groups::run),
        ("/network.o", network::run),
        ("/helpers.o", helpers::run),
        ("/maps.o", maps::run),
        ("/kernel.o", kernel::run),
        ("/structures.o", structures::run),
        ("/replace.o", replace::run_all),
        ("/timers.o", timers::run),
        #[cfg(target_has_atomic = "64")]
        ("/objects.o", objects::run),
        #[cfg(not(target_has_atomic = "64"))]
        ("/objects.o", narrow),
        ("/dynptrs.o", dynptrs::run),
        #[cfg(target_has_atomic = "64")]
        ("/arenas.o", arenas::run),
        #[cfg(not(target_has_atomic = "64"))]
        ("/arenas.o", narrow),
        ("/inspect.o", inspect::run),
        ("/token.o", tokens::run),
        ("/jumps.o", jumps::run),
        ("/recent.o", recent::run),
        ("/trials.o", trials::run),
        ("/signing.o", signing::run),
        ("/offload.o", offload::run),
        ("/netlink.o", netlink::run),
        ("/raw.o", raw::run),
        ("/kfuncs.o", kfuncs::run),
        ("/resources.o", resources::run),
        ("/schedulers.o", schedulers::run),
        ("/attached.o", attached::run),
        ("/extensions.o", extensions::run),
        ("/modules.o", modules::run),
        ("/drivers.o", drivers::run),
        ("/latest.o", latest::run),
        ("/walks.o", walks::run),
        ("/watches.o", watches::run),
        #[cfg(target_has_atomic = "64")]
        ("/clang.o", clang::run),
        #[cfg(not(target_has_atomic = "64"))]
        ("/clang.o", narrow),
    ] {
        if Path::new(object).try_exists()? {
            part(object, run)?;
            if !Path::new("/latency.o").try_exists()? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn run() -> Result<()> {
    mount(c"proc", c"/proc")?;
    mount(c"sysfs", c"/sys")?;
    mount(c"tracefs", c"/sys/kernel/tracing")?;
    mount(c"bpf", c"/sys/fs/bpf")?;
    modules()?;
    translate()?;
    if Path::new("/hooks.o").try_exists()? {
        return contracts::rust_hooks();
    }
    if Path::new("/pmu.o").try_exists()? {
        return profile::hardware();
    }
    if Path::new("/driver.o").try_exists()? {
        return packets::driver();
    }
    if Path::new("/userspace.o").try_exists()? {
        userspace::run()?;
        if !Path::new("/latency.o").try_exists()? {
            return Ok(());
        }
    }
    if Path::new("/profile.o").try_exists()? {
        profile::run()?;
        if !Path::new("/latency.o").try_exists()? {
            return Ok(());
        }
    }
    if Path::new("/branches.o").try_exists()? {
        branches::run()?;
        if !Path::new("/latency.o").try_exists()? {
            return Ok(());
        }
    }
    if Path::new("/packets.o").try_exists()? {
        packets::run()?;
        if !Path::new("/latency.o").try_exists()? {
            return Ok(());
        }
    }
    if tests()? {
        return Ok(());
    }
    ledger::run()?;
    if Path::new("/test").try_exists()? {
        return given();
    }
    let (runs, calls) = if std::env::var_os("RSL_EBPF_BENCH").is_some() {
        (11, "50000")
    } else {
        (1, "10000")
    };
    let mut programs = ["/latency.o", "/paired.o"];
    for _ in 0..runs {
        for object in programs {
            part(&format!("latency: {object}"), || {
                let status = Command::new("/latency").args([object, calls]).status()?;
                if !status.success() {
                    return Err(format!("exited with {status}").into());
                }
                Ok(())
            })?;
        }
        programs.reverse();
    }
    if Path::new("/native.o").try_exists()? {
        contracts::run()?;
        arguments::run()?;
    }
    Ok(())
}

/// Run the test that the caller of `guest.py` passed.
fn given() -> Result<()> {
    let mut test = Command::new("/test");
    if Path::new("/test.o").try_exists()? {
        test.arg("/test.o");
    }
    let status = test.status()?;
    if !status.success() {
        return Err(format!("test exited with {status}").into());
    }
    Ok(())
}

/// Turn the guest off.
fn stop() {
    // SAFETY: The runner starts this init in its own VM and waits for it
    // to exit. No command arguments or pointers are read by poweroff.
    unsafe { libc::reboot(libc::RB_POWER_OFF) };
}

fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some(tokens::CONTAINER) {
        return tokens::container();
    }
    if std::env::args().nth(1).as_deref() == Some(raw::STARTED) {
        return raw::started();
    }
    if std::process::id() != 1 || std::env::var("RSL_EBPF_GUEST").as_deref() != Ok("1") {
        return Err("this init runs only in the RSL eBPF guest".into());
    }
    // Otherwise the kernel's own report about a dead init hides the message.
    std::panic::set_hook(Box::new(|panic| {
        let _ = writeln!(io::stdout().lock(), "\nRSL_EBPF_FAIL {panic}");
        stop();
    }));

    // A child may leave its last line unterminated. Keep the result on
    // its own line even after an error or a partial write.
    match run() {
        Ok(()) => writeln!(io::stdout().lock(), "\nRSL_EBPF_PASS")?,
        Err(error) => writeln!(io::stdout().lock(), "\nRSL_EBPF_FAIL {error:?}")?,
    }
    stop();
    Err(io::Error::last_os_error().into())
}
