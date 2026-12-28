//! A stateful alternative to shipping separate entry and exit records.
//! One thread owns its private key for the lifetime of the experiment.

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use rsl_ebpf::maps::Update;
use rsl_ebpf::producer::{Counters, HashMap, Ring, monotonic_ns, pid_tgid};

#[unsafe(no_mangle)]
#[unsafe(link_section = "license")]
static LICENSE: [u8; 4] = *b"GPL\0";

#[unsafe(no_mangle)]
#[unsafe(link_section = "maps")]
static STARTS: HashMap<8, 8> = HashMap::new(1);

#[unsafe(no_mangle)]
#[unsafe(link_section = "maps")]
static EVENTS: Ring = Ring::new(64 * 1024);

/// Successful output, failed output and pairing errors respectively.
#[unsafe(no_mangle)]
#[unsafe(link_section = "maps")]
static COUNTS: Counters = Counters::new(3);

#[unsafe(no_mangle)]
static OWNER: u64 = 0;

#[inline(always)]
fn key() -> Option<[u8; 8]> {
    // SAFETY: Patched once before verification and then frozen.
    let owner = unsafe { (&raw const OWNER).read_volatile() };
    (owner != 0 && owner == pid_tgid()).then(|| owner.to_ne_bytes())
}

#[unsafe(no_mangle)]
#[unsafe(link_section = "tracepoint/syscalls/sys_enter_getpid")]
pub extern "C" fn enter(_: *const u8) -> u32 {
    let Some(key) = key() else { return 0 };
    if STARTS
        .update(&key, &monotonic_ns().to_ne_bytes(), Update::Insert)
        .is_err()
    {
        let _ = COUNTS.increment(2);
    }
    0
}

#[unsafe(no_mangle)]
#[unsafe(link_section = "tracepoint/syscalls/sys_exit_getpid")]
pub extern "C" fn leave(_: *const u8) -> u32 {
    let Some(key) = key() else { return 0 };
    let end = monotonic_ns();

    // SAFETY: A thread cannot be in two getpid syscalls simultaneously.
    // Only its entry/exit hooks mutate this key. The test uses a fresh
    // private map and userspace waits for detach before inspecting it.
    let start = unsafe { STARTS.lookup(&key) };
    if let Some(start) = start
        && STARTS.delete(&key).is_ok()
    {
        let elapsed = end.wrapping_sub(u64::from_ne_bytes(start));
        let sent = EVENTS.output(&elapsed.to_ne_bytes());
        let _ = COUNTS.increment(u32::from(!sent));
        return 0;
    }
    let _ = COUNTS.increment(2);
    0
}

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
