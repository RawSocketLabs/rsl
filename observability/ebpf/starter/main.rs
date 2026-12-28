//! Check an embedded BPF object offline. In the RSL guest, count our own calls.

use std::error::Error;

use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::{Image, ProgramSection};
use rsl_ebpf::loader::{PerCpuCounters, counter, take};
use rsl_ebpf::program::Hook;

const OBJECT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/count"));
const EXPECTED: u64 = 5;

fn getpid() {
    // SAFETY: getpid takes no arguments. Go through the kernel on every call.
    unsafe { libc::syscall(libc::SYS_getpid) };
}

fn main() -> Result<(), Box<dyn Error>> {
    // SAFETY: gettid takes no arguments and returns the current thread ID.
    let tid = u32::try_from(unsafe { libc::syscall(libc::SYS_gettid) })?;

    // Match the producer's pid_tgid() in the guest's initial PID namespace.
    let owner = (u64::from(std::process::id()) << 32) | u64::from(tid);
    let mut globals = Globals::default();
    globals.set("OWNER", owner)?;
    let plan = Image::parse(OBJECT)?.bind(&globals)?;
    if plan.inventory().programs.get("count") != Some(&ProgramSection::TracePoint)
        || !plan.inventory().maps.contains_key("CALLS")
    {
        return Err("expected the count tracepoint and CALLS map".into());
    }

    // A normal cargo run ends before the first BPF system call.
    if std::env::var("RSL_EBPF_GUEST").as_deref() != Ok("1") {
        println!("linked count and CALLS offline");
        return Ok(());
    }

    let mut app = plan.load()?;
    let calls: PerCpuCounters = take(&mut app, "CALLS")?;
    let link = Hook::TracePoint {
        category: "syscalls",
        event: "sys_enter_getpid",
    }
    .install(&mut app, "count")?;
    for _ in 0..EXPECTED {
        getpid();
    }
    let observed = counter(&calls, 0)?;
    drop(link);

    // A call after detaching must leave the count unchanged.
    getpid();
    let after = counter(&calls, 0)?;
    if observed != EXPECTED || after != observed {
        return Err(
            format!("expected {EXPECTED} calls, observed {observed} and then {after}").into(),
        );
    }
    println!("observed {observed} calls, detached");
    Ok(())
}
