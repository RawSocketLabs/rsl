//! Attach the program of the object `watches` to addresses of this process.

use std::fs;
use std::io::{self, Write};
use std::ptr;
use std::thread;
use std::time::Duration;

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{Events, Object};
use rsl_ebpf::program::{
    Access, Counter, Hook, Link, ProgramError, SampleMode, SampleScope, Sampling,
};

use super::{Result, page_size, part};

/// Machines whose processor and kernel are known to have watchpoints.
const CERTAIN: bool = cfg!(any(target_arch = "x86_64", target_arch = "aarch64"));

/// Who uses the variables of this test. On 64-bit `PowerPC`, QEMU 11.1 takes the
/// bit for the kernel for the one for applications, so a watch of applications
/// alone would report nothing.
const USERS: SampleMode = if cfg!(target_arch = "powerpc64") {
    SampleMode::Both
} else {
    SampleMode::User
};

/// QEMU lets Linux for 32-bit `PowerPC` set a watchpoint, but never triggers it.
const SILENT: bool = cfg!(target_arch = "powerpc");

/// Before version 8, Linux cannot watch only writes on 32-bit ARM, nor the
/// kernel. To go on after a use, it needs a kind of breakpoint that QEMU does
/// not have, so here each attachment reports one use.
const OLD_ARM: bool = cfg!(target_arch = "arm");

/// Another function to call.
#[inline(never)]
extern "C" fn called(value: u64) -> u64 {
    std::hint::black_box(value.rotate_left(3))
}

pub(super) fn run() -> Result<()> {
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let bytes = fs::read("/watches.o")?;
    let mut app = Image::parse(&bytes)?
        .bind_for(&Globals::default(), &Btf::parse(&kernel)?)?
        .load()?;
    let mut uses: Events<u64> = app.events("USES")?;
    part("watches: pages", || pages(&mut app, &mut uses))?;
    part("watches: memory", || memory(&app, &mut uses))?;
    part("watches: code", || code(&app, &mut uses))?;
    part("watches: kernel", || clock(&app, &mut uses))
}

/// Everything that the program reported since the last call.
fn drain(uses: &mut Events<u64>) -> Result<Vec<u64>> {
    let mut all = Vec::new();
    while let Some(address) = uses.read()? {
        all.push(address);
    }
    Ok(all)
}

/// The first write to a new page has to report its address.
fn pages(app: &mut Object, uses: &mut Events<u64>) -> Result<()> {
    let size = usize::try_from(page_size())?;
    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
    let access = libc::PROT_READ | libc::PROT_WRITE;

    // SAFETY: Linux chooses the place of this new mapping.
    let page = unsafe { libc::mmap(ptr::null_mut(), size, access, flags, -1, 0) };
    if page == libc::MAP_FAILED {
        return Err(io::Error::last_os_error().into());
    }
    let faults = Sampling::period(Counter::PageFaults, 1)?;
    let link = Hook::PerfEvent(faults).install(app, "used")?;

    // SAFETY: The page above is writable, and nothing else uses it.
    unsafe { page.cast::<u8>().write_volatile(1) };
    drop(link);

    // SAFETY: This is the whole mapping, and nothing refers to it.
    unsafe { libc::munmap(page, size) };
    let seen = drain(uses)?;
    if seen.contains(&(page as u64)) {
        Ok(())
    } else {
        Err(format!("no fault at {page:?}: {seen:x?}").into())
    }
}

/// Attach, or say that the machine cannot watch this.
fn attach(app: &Object, watch: Sampling, what: &str) -> Result<Option<Link>> {
    let program = app.program("used").ok_or("missing used")?;
    match Hook::PerfEvent(watch).attach(program) {
        Ok(link) => Ok(Some(link)),
        Err(ProgramError::Io(error)) if !CERTAIN => {
            writeln!(
                io::stdout(),
                "not tested on this machine: watching {what} ({error})"
            )?;
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

/// Compare the reports with the uses that this test made.
fn compare(uses: &mut Events<u64>, address: u64, count: usize) -> Result<()> {
    let seen = drain(uses)?;
    if seen == vec![address; count] {
        Ok(())
    } else if seen.is_empty() && SILENT {
        writeln!(
            io::stdout(),
            "not tested on this machine: watching {address:#x}, as nothing was reported"
        )?;
        Ok(())
    } else {
        Err(format!("expected {count} uses of {address:#x}, not {seen:x?}").into())
    }
}

fn memory(app: &Object, uses: &mut Events<u64>) -> Result<()> {
    // 32-bit processors would use a wider variable in two steps.
    let mut value = 1usize;
    let place = &raw mut value;
    let address = place as u64;
    for (access, what, expected) in [
        (Access::Write, "writes", 2),
        (Access::ReadOrWrite, "reads and writes", 5),
    ] {
        let Some(link) = attach(
            app,
            Sampling::watch(access, address, size_of::<usize>() as u64).mode(USERS),
            what,
        )?
        else {
            continue;
        };

        // SAFETY: The place is a live variable that only this code uses.
        unsafe {
            place.write_volatile(2);
            place.write_volatile(3);
            for _ in 0..3 {
                assert_eq!(place.read_volatile(), 3);
            }
        }
        drop(link);
        let expected = if OLD_ARM { 1 } else { expected };

        // Nobody watches this one.
        // SAFETY: As above.
        unsafe { place.write_volatile(4) };
        compare(uses, address, expected)?;
    }
    Ok(())
}

fn code(app: &Object, uses: &mut Events<u64>) -> Result<()> {
    // Call through this address, so that the compiler cannot use a copy.
    let function = std::hint::black_box(called as extern "C" fn(u64) -> u64);
    let address = function as *const () as u64;
    let watch = Sampling::watch(Access::Execute, address, size_of::<usize>() as u64);
    let Some(link) = attach(app, watch, "code")? else {
        return Ok(());
    };
    for value in 0..4 {
        std::hint::black_box(function(value));
    }
    drop(link);
    function(5);
    compare(uses, address, if OLD_ARM { 1 } else { 4 })
}

/// The kernel's clock ticks on any CPU, so watch it on all of them.
fn clock(app: &Object, uses: &mut Events<u64>) -> Result<()> {
    let symbols = fs::read_to_string("/proc/kallsyms")?;
    let address = symbols
        .lines()
        .find(|line| line.split(' ').nth(2) == Some("jiffies_64"))
        .and_then(|line| line.split(' ').next())
        .ok_or("missing jiffies_64")?;
    let address = u64::from_str_radix(address, 16)?;
    let mut links = Vec::new();
    for cpu in 0..u32::try_from(thread::available_parallelism()?.get())? {
        let watch = Sampling::watch(Access::Write, address, size_of::<usize>() as u64)
            .mode(SampleMode::Kernel)
            .within(SampleScope::Cpu(cpu));
        let Some(link) = attach(app, watch, "the kernel")? else {
            return Ok(());
        };
        links.push(link);
    }
    thread::sleep(Duration::from_millis(200));
    drop(links);
    let seen = drain(uses)?;
    if seen.is_empty() && SILENT {
        writeln!(
            io::stdout(),
            "not tested on this machine: watching the kernel, as nothing was reported"
        )?;
        return Ok(());
    }
    if seen.is_empty() || seen.iter().any(|used| *used != address) {
        return Err(format!("expected ticks at {address:#x}, not {seen:x?}").into());
    }
    Ok(())
}
