//! PID 1 for the disposable, networkless test guest built by the runner.
//! This binary is never run by the host's ordinary test suite.

mod arguments;
mod contracts;
mod packets;
mod profile;
#[cfg(target_arch = "x86_64")]
mod userspace;

use std::error::Error;
use std::ffi::CStr;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn mount(kind: &CStr, path: &CStr) -> Result<()> {
    // SAFETY: All strings are terminated and live through mount. These
    // pseudo filesystems need no additional data argument.
    let status = unsafe {
        libc::mount(
            kind.as_ptr(),
            path.as_ptr(),
            kind.as_ptr(),
            libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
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

fn run() -> Result<()> {
    mount(c"proc", c"/proc")?;
    mount(c"sysfs", c"/sys")?;
    mount(c"tracefs", c"/sys/kernel/tracing")?;
    mount(c"bpf", c"/sys/fs/bpf")?;
    if Path::new("/hooks.o").try_exists()? {
        return contracts::rust_hooks();
    }
    if Path::new("/pmu.o").try_exists()? {
        return profile::hardware();
    }
    if Path::new("/driver.o").try_exists()? {
        return packets::driver();
    }
    #[cfg(target_arch = "x86_64")]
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
    if Path::new("/test").try_exists()? {
        let mut test = Command::new("/test");
        if Path::new("/test.o").try_exists()? {
            test.arg("/test.o");
        }
        let status = test.status()?;
        if !status.success() {
            return Err(format!("test exited with {status}").into());
        }
        return Ok(());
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

fn main() -> Result<()> {
    if std::process::id() != 1 || std::env::var("RSL_EBPF_GUEST").as_deref() != Ok("1") {
        return Err("this init runs only in the RSL eBPF guest".into());
    }
    // A child may leave its last line unterminated. Keep the result on
    // its own line even after an error or a partial write.
    match run() {
        Ok(()) => writeln!(io::stdout().lock(), "\nRSL_EBPF_PASS")?,
        Err(error) => writeln!(io::stdout().lock(), "\nRSL_EBPF_FAIL {error:?}")?,
    }

    // SAFETY: The runner starts this init in its own VM and waits for it
    // to exit. No command arguments or pointers are read by poweroff.
    unsafe { libc::reboot(libc::RB_POWER_OFF) };
    Err(io::Error::last_os_error().into())
}
