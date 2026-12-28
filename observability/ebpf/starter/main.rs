//! Check an embedded BPF object offline. In the RSL guest, count our own calls.

use std::error::Error;

use rsl_ebpf::loader::counter;
use rsl_ebpf::producer::ThreadFilter;

mod observer {
    include!(concat!(env!("OUT_DIR"), "/count.rs"));
}
use observer::{Config, Observer};

const EXPECTED: u64 = 5;

fn getpid() {
    // SAFETY: getpid takes no arguments. Go through the kernel on every call.
    unsafe { libc::syscall(libc::SYS_getpid) };
}

fn main() -> Result<(), Box<dyn Error>> {
    // SAFETY: gettid takes no arguments and returns the current thread ID.
    let tid = u32::try_from(unsafe { libc::syscall(libc::SYS_gettid) })?;

    // Match the producer's pid_tgid() in the guest's initial PID namespace.
    let owner = ThreadFilter::key(std::process::id(), tid);
    let plan = Observer::prepare(&Config { owner })?;

    // A normal cargo run ends before the first BPF system call.
    if std::env::var("RSL_EBPF_GUEST").as_deref() != Ok("1") {
        println!("linked count and CALLS offline");
        return Ok(());
    }

    let mut app = Observer::load(&plan)?;
    let links = app.attach()?;
    for _ in 0..EXPECTED {
        getpid();
    }
    let observed = counter(&app.calls, 0)?;
    drop(links);

    // A call after detaching must leave the count unchanged.
    getpid();
    let after = counter(&app.calls, 0)?;
    if observed != EXPECTED || after != observed {
        return Err(
            format!("expected {EXPECTED} calls, observed {observed} and then {after}").into(),
        );
    }
    println!("observed {observed} calls, detached");
    Ok(())
}
