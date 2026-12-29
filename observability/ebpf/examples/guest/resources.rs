//! Run the programs of the object `resources`, which use memory, cgroups,
//! sockets and keys through the kernel's functions.

use std::ffi::CStr;
use std::fs::{self, File};
use std::hint;
use std::io::{self, Write};
use std::net::{Ipv4Addr, UdpSocket};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::time::Duration;

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::Array;

use super::helpers::App;
use super::packets::{cgroups, enable};
use super::raw::inside;
use super::signing::{PROCESS, add_key};
use super::{Result, mount, page_size, part};

/// What the programs read from this process.
static TEXT: &CStr = c"from the host";

pub(super) fn run() -> Result<()> {
    cgroups()?;
    enable(c"lo")?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let object = fs::read("/resources.o")?;
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    let ring = add_key(c"keyring", c"rsl-text", &[], PROCESS)?;
    add_key(c"asymmetric", c"signer", &fs::read("/signer.der")?, ring)?;
    let signature = fs::read("/text.p7s")?;
    let signed = u32::try_from(signature.len())?;

    let mut globals = Globals::default();
    globals.set("TEXT", TEXT.as_ptr() as u64)?;
    globals.set("PORT", u32::from(socket.local_addr()?.port()))?;
    globals.set("RING", u32::try_from(ring)?)?;
    globals.set("SIGNED", signed)?;
    let mut app = App::load(
        "resources",
        &Image::parse(&object)?.bind_for(&globals, &btf)?,
    )?;
    let stored: Array<[u8; 1024]> = app
        .object
        .map("SIGNATURE")
        .ok_or("missing map")?
        .clone()
        .try_into()?;
    let mut bytes = [0; 1024];
    bytes[..signature.len()].copy_from_slice(&signature);
    stored.set(0, &bytes)?;

    call(&mut app, "copies")?;
    app.passed("copies", 0, 1)?;
    call(&mut app, "areas")?;
    app.passed("areas", 1, 1)?;
    part("resources: signalled", || signalled(&mut app))?;

    fs::write("/sys/fs/cgroup/cgroup.subtree_control", "+memory")?;
    inside(|| {
        mark(c"/sys/fs/cgroup/inside")?;
        let touched = hint::black_box(vec![1u8; 4 << 20]);
        call(&mut app, "groups")?;
        call(&mut app, "memory")?;
        drop(touched);
        Ok(())
    })?;
    fs::write("/sys/fs/cgroup/cgroup.subtree_control", "-memory")?;
    app.passed("groups", 3, 1)?;
    app.passed("memory", 4, 1)?;
    call(&mut app, "caches")?;
    app.passed("caches", 5, 1)?;

    let buffer = shared(3 * page_size())?;
    call(&mut app, "shared")?;
    app.noted("shared", 6, 1, 3 * page_size())?;
    drop(buffer);
    call(&mut app, "waking")?;
    let known = cfg!(any(target_arch = "x86_64", target_arch = "aarch64"));
    if !known && app.notes.value(7)? == 2 {
        writeln!(
            io::stdout(),
            "not tested without CONFIG_PM_SLEEP: wakeup sources"
        )?;
    } else {
        app.noted("waking", 7, 1, 1)?;
    }

    call(&mut app, "sends")?;
    app.passed("sends", 8, 1)?;
    let mut data = [0; 8];
    let length = socket.recv(&mut data)?;
    assert_eq!(&data[..length], b"kernel");
    call(&mut app, "trusts")?;
    app.passed("trusts", 9, 1)?;
    call(&mut app, "counts")?;
    app.passed("counts", 10, 1)
}

/// Load a program and run it once.
pub(super) fn call(app: &mut App, name: &str) -> Result<()> {
    let program = app.object.program_mut(name).ok_or("missing program")?;
    program
        .load()
        .map_err(|error| format!("loading {name}: {error}"))?;
    app.program(name)?.run(&mut [])?;
    Ok(())
}

/// Let a child run the program that signals its caller, because Linux keeps
/// programs from signalling the first process, which this one is. The child
/// takes the signal and the number that comes with it.
fn signalled(app: &mut App) -> Result<()> {
    app.object
        .program_mut("casts")
        .ok_or("missing program")?
        .load()?;
    let program = app.program("casts")?;

    // SAFETY: This process has one thread. The child uses only live locals,
    // and a signal set and signal information of zeros are valid.
    let status = unsafe {
        let child = libc::fork();
        if child == 0 {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigaddset(&raw mut set, libc::SIGUSR1);
            libc::sigprocmask(libc::SIG_BLOCK, &raw const set, std::ptr::null_mut());
            let ran = program.run(&mut []).is_ok();
            let wait = libc::timespec {
                tv_sec: 1,
                tv_nsec: 0,
            };
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let signal = libc::sigtimedwait(&raw const set, &raw mut info, &raw const wait);
            let taken = signal == libc::SIGUSR1 && info.si_value().sival_ptr as usize == 77;
            libc::_exit(i32::from(!(ran && taken)));
        }
        let mut status = 0;
        libc::waitpid(child, &raw mut status, 0);
        status
    };
    app.passed("casts", 2, 1)?;
    assert_eq!(status, 0);
    Ok(())
}

/// Leave four bytes at a cgroup.
fn mark(path: &CStr) -> Result<()> {
    // SAFETY: Both texts end with a zero, and the value has four bytes.
    let code = unsafe {
        libc::setxattr(
            path.as_ptr(),
            c"user.rsl".as_ptr(),
            b"left".as_ptr().cast(),
            4,
            0,
        )
    };
    if code != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

/// Get memory that devices could share.
pub(super) fn shared(size: u64) -> Result<OwnedFd> {
    /// `struct dma_heap_allocation_data`.
    #[repr(C)]
    struct Request {
        size: u64,
        fd: u32,
        fd_flags: u32,
        heap_flags: u64,
    }

    /// `DMA_HEAP_IOCTL_ALLOC`.
    const ALLOCATE: u64 = 0xc018_4800;

    if !Path::new("/dev/dma_heap").try_exists()? {
        mount(c"devtmpfs", c"/dev")?;
    }
    let heap = File::open("/dev/dma_heap/system")?;
    let mut request = Request {
        size,
        fd: 0,
        fd_flags: u32::try_from(libc::O_CLOEXEC)?,
        heap_flags: 0,
    };

    // SAFETY: Linux reads and writes the live request, which has the size
    // that is part of the command.
    let code = unsafe { libc::ioctl(heap.as_raw_fd(), ALLOCATE as _, &raw mut request) };
    if code != 0 {
        return Err(io::Error::last_os_error().into());
    }

    // SAFETY: Linux made this descriptor for the caller.
    Ok(unsafe { OwnedFd::from_raw_fd(i32::try_from(request.fd)?) })
}
