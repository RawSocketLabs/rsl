//! A cooperative provider and its observer in the same process.
//! The two sites have different operands. Only the first has a counter.

use std::fs;
use std::io::{self, Write};
use std::time::{Duration, Instant};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{Object, PerCpuCounters, counter, take};
#[cfg(target_arch = "aarch64")]
use rsl_ebpf::probe::aarch64::{Argument, Source};
#[cfg(target_arch = "arm")]
use rsl_ebpf::probe::arm::{Argument, Source};
#[cfg(target_arch = "loongarch64")]
use rsl_ebpf::probe::loongarch64::{Argument, Source};
#[cfg(target_arch = "mips64")]
use rsl_ebpf::probe::mips64::{Argument, Source};
#[cfg(target_arch = "powerpc")]
use rsl_ebpf::probe::powerpc::{Argument, Source};
#[cfg(target_arch = "powerpc64")]
use rsl_ebpf::probe::powerpc64::{Argument, Source};
#[cfg(target_arch = "riscv64")]
use rsl_ebpf::probe::riscv64::{Argument, Source};
#[cfg(target_arch = "s390x")]
use rsl_ebpf::probe::s390x::{Argument, Source};
#[cfg(target_arch = "x86_64")]
use rsl_ebpf::probe::x86_64::{Argument, Source};
#[cfg(target_arch = "aarch64")]
use rsl_ebpf::producer::aarch64::Register;
#[cfg(target_arch = "arm")]
use rsl_ebpf::producer::arm::Register;
#[cfg(target_arch = "loongarch64")]
use rsl_ebpf::producer::loongarch64::Register;
#[cfg(target_arch = "mips64")]
use rsl_ebpf::producer::mips64::Register;
#[cfg(target_arch = "powerpc")]
use rsl_ebpf::producer::powerpc::Register;
#[cfg(target_arch = "powerpc64")]
use rsl_ebpf::producer::powerpc64::Register;
#[cfg(target_arch = "riscv64")]
use rsl_ebpf::producer::riscv64::Register;
#[cfg(target_arch = "s390x")]
use rsl_ebpf::producer::s390x::Register;
#[cfg(target_arch = "x86_64")]
use rsl_ebpf::producer::x86_64::Register;
use rsl_ebpf::program::{Hook, ProbeFile, ProgramError, Usdt};

use super::{Result, contracts};

#[cfg(target_arch = "x86_64")]
const SITES: [Register; 2] = [Register::Rdi, Register::Rsi];
#[cfg(target_arch = "aarch64")]
const SITES: [Register; 2] = [Register::X0, Register::X1];
#[cfg(target_arch = "s390x")]
const SITES: [Register; 2] = [Register::R2, Register::R3];
#[cfg(target_arch = "arm")]
const SITES: [Register; 2] = [Register::R0, Register::R1];
#[cfg(any(
    target_arch = "riscv64",
    target_arch = "loongarch64",
    target_arch = "mips64"
))]
const SITES: [Register; 2] = [Register::A0, Register::A1];
#[cfg(any(target_arch = "powerpc", target_arch = "powerpc64"))]
const SITES: [Register; 2] = [Register::R3, Register::R4];

/// What depends on the processor in the provider below: its instructions and
/// the place of the argument at each site.
#[cfg(target_arch = "x86_64")]
macro_rules! native {
    (code) => {
        r"
    lea rax, [rdi + 1]
.Lphase1:
    nop
    mov rsi, rax
.Lphase2:
    nop
    ret
"
    };
    (first) => {
        r#"    .asciz "rsl", "phase", "8@%rdi""#
    };
    (second) => {
        r#"    .asciz "rsl", "phase", "8@%rsi""#
    };
}
#[cfg(target_arch = "aarch64")]
macro_rules! native {
    (code) => {
        r"
    add x1, x0, 1
.Lphase1:
    nop
.Lphase2:
    nop
    mov x0, x1
    ret
"
    };
    (first) => {
        r#"    .asciz "rsl", "phase", "8@x0""#
    };
    (second) => {
        r#"    .asciz "rsl", "phase", "8@x1""#
    };
}

#[cfg(target_arch = "s390x")]
macro_rules! native {
    (code) => {
        r"
    lgr %r3, %r2
    aghi %r3, 1
.Lphase1:
    nopr %r7
.Lphase2:
    nopr %r7
    lgr %r2, %r3
    br %r14
"
    };
    (first) => {
        r#"    .asciz "rsl", "phase", "8@%r2""#
    };
    (second) => {
        r#"    .asciz "rsl", "phase", "8@%r3""#
    };
}
#[cfg(target_arch = "riscv64")]
macro_rules! native {
    (code) => {
        r"
    addi a1, a0, 1
.Lphase1:
    nop
.Lphase2:
    nop
    mv a0, a1
    ret
"
    };
    (first) => {
        r#"    .asciz "rsl", "phase", "8@a0""#
    };
    (second) => {
        r#"    .asciz "rsl", "phase", "8@a1""#
    };
}
#[cfg(target_arch = "powerpc64")]
macro_rules! native {
    (code) => {
        r"
    addi 4, 3, 1
.Lphase1:
    nop
.Lphase2:
    nop
    mr 3, 4
    blr
"
    };
    (first) => {
        r#"    .asciz "rsl", "phase", "8@3""#
    };
    (second) => {
        r#"    .asciz "rsl", "phase", "8@4""#
    };
}
#[cfg(target_arch = "powerpc")]
macro_rules! native {
    (code) => {
        r"
    addi 4, 3, 1
.Lphase1:
    nop
.Lphase2:
    nop
    mr 3, 4
    blr
"
    };
    (first) => {
        r#"    .asciz "rsl", "phase", "4@3""#
    };
    (second) => {
        r#"    .asciz "rsl", "phase", "4@4""#
    };
}
#[cfg(target_arch = "arm")]
macro_rules! native {
    (code) => {
        r"
    add r1, r0, #1
.Lphase1:
    nop
.Lphase2:
    nop
    mov r0, r1
    bx lr
"
    };
    (first) => {
        r#"    .asciz "rsl", "phase", "4@r0""#
    };
    (second) => {
        r#"    .asciz "rsl", "phase", "4@r1""#
    };
}
#[cfg(target_arch = "mips64")]
macro_rules! native {
    (code) => {
        r"
    .set push
    .set noreorder
    daddiu $5, $4, 1
.Lphase1:
    nop
.Lphase2:
    nop
    jr $31
    move $2, $5
    .set pop
"
    };
    (first) => {
        r#"    .asciz "rsl", "phase", "8@$4""#
    };
    (second) => {
        r#"    .asciz "rsl", "phase", "8@$5""#
    };
}
#[cfg(target_arch = "loongarch64")]
macro_rules! native {
    (code) => {
        r"
    addi.d $a1, $a0, 1
.Lphase1:
    nop
.Lphase2:
    nop
    move $a0, $a1
    ret
"
    };
    (first) => {
        r#"    .asciz "rsl", "phase", "8@$r4""#
    };
    (second) => {
        r#"    .asciz "rsl", "phase", "8@$a1""#
    };
}

/// Three values of the size of a pointer.
#[cfg(target_pointer_width = "64")]
macro_rules! pointers {
    ($values:literal) => {
        concat!("    .quad ", $values)
    };
}
#[cfg(target_pointer_width = "32")]
macro_rules! pointers {
    ($values:literal) => {
        concat!("    .long ", $values)
    };
}

// Define the complete provider here so that the example needs neither
// systemtap headers nor an additional runtime. Keep both instructions in
// one exported function to give the notes a stable order in a PIE. The counter
// has pages of its own, so that no other segment maps its place in the file.
core::arch::global_asm!(
    r#"
    .pushsection .stapsdt.base,"a",%progbits
.Lsdt_base:
    .byte 0
    .popsection

    .pushsection .probes,"aw",%progbits
    .balign 65536
    .hidden rsl_counter
    .global rsl_counter
    .type rsl_counter,%object
rsl_counter:
    .short 0
    .size rsl_counter, 2
    .popsection

    .pushsection .text.rsl_work,"ax",%progbits
    .global rsl_work
    .type rsl_work,%function
rsl_work:
"#,
    native!(code),
    r#"
    .size rsl_work, .-rsl_work
    .popsection

    .pushsection .note.stapsdt,"",%note
    .balign 4
    .long 8, .Lend1-.Lstart1, 3
    .asciz "stapsdt"
.Lstart1:
"#,
    pointers!(".Lphase1, .Lsdt_base, rsl_counter"),
    native!(first),
    r#"
.Lend1:
    .balign 4
    .long 8, .Lend2-.Lstart2, 3
    .asciz "stapsdt"
.Lstart2:
"#,
    pointers!(".Lphase2, .Lsdt_base, 0"),
    native!(second),
    r#"
.Lend2:
    .balign 4
    .popsection
    "#
);

unsafe extern "C" {
    /// C leaf function implemented above. Returns the first argument plus one.
    safe fn rsl_work(n: usize) -> usize;

    /// Dedicated aligned SDT reference counter. Only the kernel writes it.
    static mut rsl_counter: u16;
}

fn semaphore(expected: u16) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        // SAFETY: This is an aligned two-byte provider counter. No Rust
        // reference to it exists. Link retirement can be deferred.
        let value = unsafe { (&raw const rsl_counter).read_volatile() };
        if value == expected {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("expected USDT counter {expected}, got {value}").into());
        }
        std::thread::yield_now();
    }
}

fn check(calls: &PerCpuCounters, expected: u64) -> Result<()> {
    for slot in [0, 1, 2, 3, 5] {
        let actual = counter(calls, slot)?;
        let wanted = if slot < 4 { expected } else { 0 };
        if actual != wanted {
            return Err(format!("probe slot {slot} counted {actual}, expected {wanted}").into());
        }
    }
    Ok(())
}

fn measure(iterations: u64) -> Result<u128> {
    let start = Instant::now();
    for _ in 0..iterations {
        if rsl_work(41) != 42 {
            return Err("unexpected observed function result".into());
        }
    }
    Ok(start.elapsed().as_nanos())
}

// In this single-threaded guest leave three free slots. Verification
// takes one, then the first site needs a perf FD and a link FD. It drops
// the perf FD on success, leaving one slot too few for the second link.
fn check_rollback(app: &mut Object, event: &Usdt<'_>) -> Result<()> {
    let mut saved = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: Both limit calls use live, correctly sized structs. This
    // init process has no concurrent users of the descriptor table.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut saved) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let last = (0..1024)
        .filter(|&fd| {
            // SAFETY: F_GETFD only queries whether this descriptor is open.
            (unsafe { libc::fcntl(fd, libc::F_GETFD) }) < 0
                && io::Error::last_os_error().raw_os_error() == Some(libc::EBADF)
        })
        .nth(2)
        .ok_or("guest descriptor table unexpectedly full")?;
    let limited = libc::rlimit {
        rlim_cur: u64::try_from(last + 1)?,
        ..saved
    };

    // SAFETY: Change only the soft limit until install returns.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limited) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let failed = event.install(app, "phase");

    // SAFETY: Restore the original pair read from this process.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const saved) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    if !matches!(failed, Err(ProgramError::Io(ref e)) if e.raw_os_error() == Some(libc::EMFILE))
        || app.program("phase").ok_or("missing phase")?.fd().is_ok()
    {
        return Err(format!("USDT rollback failed {failed:?}").into());
    }
    semaphore(0)
}

pub(super) fn run() -> Result<()> {
    let executable = ProbeFile::current()?;
    let function = executable.function("rsl_work")?;
    let mut event = executable.usdt("rsl", "phase")?;
    if event.sites().len() != 2 {
        return Err("expected two static sites".into());
    }
    for (site, reg) in event.sites().iter().zip(SITES) {
        let note = site.note().ok_or("missing static note")?;
        let expected = Argument {
            width: u8::try_from(size_of::<usize>())?,
            signed: false,
            source: Source::Register(reg),
        };
        #[cfg(target_arch = "x86_64")]
        let arguments = note.x86_64_arguments()?;
        #[cfg(target_arch = "aarch64")]
        let arguments = note.aarch64_arguments()?;
        #[cfg(target_arch = "s390x")]
        let arguments = note.s390x_arguments()?;
        #[cfg(target_arch = "riscv64")]
        let arguments = note.riscv64_arguments()?;
        #[cfg(target_arch = "powerpc64")]
        let arguments = note.powerpc64_arguments()?;
        #[cfg(target_arch = "loongarch64")]
        let arguments = note.loongarch64_arguments()?;
        #[cfg(target_arch = "arm")]
        let arguments = note.arm_arguments()?;
        #[cfg(target_arch = "mips64")]
        let arguments = note.mips64_arguments()?;
        #[cfg(target_arch = "powerpc")]
        let arguments = note.powerpc_arguments()?;
        if arguments != [expected] || note.semaphore.is_some() != (site.cookie() == 1) {
            return Err("unexpected provider arguments or semaphore".into());
        }
    }
    let bytes = fs::read("/userspace.o")?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let plan = Image::parse(&bytes)?.bind_for(&contracts::owner()?, &btf)?;
    let mut app = plan.load()?;
    let calls: PerCpuCounters = take(&mut app, "CALLS")?;
    semaphore(0)?;
    if !matches!(event.install(&mut app, "phase"), Err(ProgramError::Io(_)))
        || app.program("phase").ok_or("missing phase")?.fd().is_ok()
    {
        return Err("untrusted semaphore was not rejected before loading".into());
    }

    // SAFETY: We own the provider above. It reserves the two writable,
    // initialized bytes of rsl_counter exclusively for kernel updates.
    unsafe { event.enable_semaphores() };
    check_rollback(&mut app, &event)?;
    let iterations = 1000;
    let bare = measure(iterations)?;
    let start = Instant::now();
    let entry = Hook::UProbe(&function).install(&mut app, "enter")?;
    let exit = Hook::UProbe(&function).install(&mut app, "leave")?;
    let links = event.install(&mut app, "phase")?;
    let install = start.elapsed().as_nanos();
    semaphore(1)?;
    if links.len() != 2 || links[0].program_id()? != links[1].program_id()? {
        return Err("USDT sites must share one program".into());
    }
    std::thread::spawn(|| rsl_work(99))
        .join()
        .map_err(|_| "worker failed")?;
    check(&calls, 0)?;
    let filtered = counter(&calls, 4)?;
    if filtered > 4 {
        return Err("more than four sibling events".into());
    }
    let observed = measure(iterations)?;
    check(&calls, iterations)?;
    drop((entry, exit, links));
    semaphore(0)?;
    measure(1)?;
    check(&calls, iterations)?;
    writeln!(
        io::stdout().lock(),
        "userspace calls={iterations} uprobe={iterations} uretprobe={iterations} usdt={} filtered={filtered} invalid=0 bare_ns={bare} install_ns={install} observed_ns={observed}",
        iterations * 2
    )?;
    Ok(())
}
