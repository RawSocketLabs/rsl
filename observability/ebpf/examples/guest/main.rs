//! PID 1 for the disposable, networkless test guest built by the runner.
//! This binary is never run by the host's ordinary test suite.

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod arenas;
mod arguments;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod attached;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod batches;
mod contracts;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod drivers;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod dynptrs;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod extensions;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod flows;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod functions;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod groups;
mod helpers;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod inspect;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod jumps;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod kernel;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod kfuncs;
mod ledger;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod loading;
mod maps;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod modules;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod netlink;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod network;
mod objects;
mod offload;
mod packets;
mod profile;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod raw;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod recent;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod replace;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod resources;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod schedulers;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod signing;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod structures;
mod timers;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod tokens;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod trials;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod userspace;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod verity;

use std::error::Error;
use std::ffi::CStr;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Command;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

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

fn run() -> Result<()> {
    mount(c"proc", c"/proc")?;
    mount(c"sysfs", c"/sys")?;
    mount(c"tracefs", c"/sys/kernel/tracing")?;
    mount(c"bpf", c"/sys/fs/bpf")?;
    modules()?;
    if Path::new("/hooks.o").try_exists()? {
        return contracts::rust_hooks();
    }
    if Path::new("/pmu.o").try_exists()? {
        return profile::hardware();
    }
    if Path::new("/driver.o").try_exists()? {
        return packets::driver();
    }
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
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
    if Path::new("/packets.o").try_exists()? {
        packets::run()?;
        if !Path::new("/latency.o").try_exists()? {
            return Ok(());
        }
    }
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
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
        ("/objects.o", objects::run),
        ("/dynptrs.o", dynptrs::run),
        ("/arenas.o", arenas::run),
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
    ] {
        if Path::new(object).try_exists()? {
            run()?;
            if !Path::new("/latency.o").try_exists()? {
                return Ok(());
            }
        }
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
            let status = Command::new("/latency").args([object, calls]).status()?;
            if !status.success() {
                return Err(format!("{object} exited with {status}").into());
            }
        }
        programs.reverse();
    }
    if Path::new("/bpfel.o").try_exists()? {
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
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    if std::env::args().nth(1).as_deref() == Some(tokens::CONTAINER) {
        return tokens::container();
    }
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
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
