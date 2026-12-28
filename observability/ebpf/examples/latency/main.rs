//! A complete bounded observer for its own thread's getpid syscalls.
//! Run with the companion Rust object in an isolated Linux test guest.

mod report;

use std::error::Error;
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use report::{Format, Report};
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{PerCpuCounters, RingMap, counter, take};
use rsl_ebpf::program::Hook;
use rsl_ebpf::ring;

fn generate(calls: usize) {
    for _ in 0..calls {
        // SAFETY: Explicitly cross the syscall boundary with no arguments.
        unsafe { libc::syscall(libc::SYS_getpid) };
    }
}

fn drain(reader: &mut ring::Reader, report: &mut Report) -> Result<(), Box<dyn Error>> {
    let end = reader.producer();
    while let Some(record) = reader.read_before(end)? {
        report.push(record.data())?;
        record.consume();
    }
    reader.publish();
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().ok_or("usage: latency OBJECT [CALLS]")?;
    let calls = args
        .next()
        .map_or(Ok(10_000), |s| s.to_string_lossy().parse::<usize>())?;
    if args.next().is_some() {
        return Err("usage: latency OBJECT [CALLS]".into());
    }
    let bytes = std::fs::read(path)?;

    // SAFETY: gettid takes no arguments and returns this thread's ID.
    let tid = u32::try_from(unsafe { libc::syscall(libc::SYS_gettid) })?;
    let owner = (u64::from(std::process::id()) << 32) | u64::from(tid);
    let mut globals = Globals::default();
    globals.set("OWNER", owner)?;
    let start = Instant::now();
    let plan = Image::parse(&bytes)?.bind(&globals)?;
    let plan_ns = start.elapsed().as_nanos();
    let paired = plan.inventory().maps.contains_key("STARTS");
    let mut report = Report::new(
        calls,
        if paired {
            Format::Duration
        } else {
            Format::Edges
        },
    )?;
    let start = Instant::now();
    let mut app = plan.load()?;
    let events: RingMap = take(&mut app, "EVENTS")?;
    let counts: PerCpuCounters = take(&mut app, "COUNTS")?;

    // SAFETY: This process exclusively consumes its fresh, unpinned ring.
    let mut reader = unsafe { events.reader()? };
    let maps_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    generate(calls);
    let bare_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    let enter = Hook::TracePoint {
        category: "syscalls",
        event: "sys_enter_getpid",
    }
    .install(&mut app, "enter")?;
    let leave = Hook::TracePoint {
        category: "syscalls",
        event: "sys_exit_getpid",
    }
    .install(&mut app, "leave")?;
    let hooks_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    for begin in (0..calls).step_by(256) {
        let batch = (calls - begin).min(256);
        generate(batch);
        if ring::wait([Some(events.as_fd())], Duration::from_secs(1))? != [true] {
            return Err("getpid tracepoints produced no data for this thread".into());
        }
        drain(&mut reader, &mut report)?;
    }
    let elapsed = start.elapsed();
    drop((enter, leave));
    let submitted = counter(&counts, 0)?;
    let dropped = counter(&counts, 1)?;
    if let Some(starts) = app.map("STARTS") {
        let faults = counter(&counts, 2)?;
        if faults != 0 {
            return Err(format!("{faults} kernel pairing errors").into());
        }
        match starts.lookup(&owner.to_ne_bytes(), &mut [0; 8]) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
            Ok(()) => return Err("unmatched kernel timestamp".into()),
        }
    }
    let summary = report.finish(submitted, dropped).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("{error} (submitted={submitted}, dropped={dropped})"),
        )
    })?;
    writeln!(
        io::stdout().lock(),
        "calls={} paired={} submitted={submitted} dropped={dropped} p50_ns={} p99_ns={} max_ns={} loop_ns={} bare_ns={bare_ns} plan_ns={plan_ns} maps_ns={maps_ns} hooks_ns={hooks_ns}",
        summary.count,
        u8::from(paired),
        summary.p50,
        summary.p99,
        summary.max,
        elapsed.as_nanos()
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsl_ebpf::testing;

    #[test]
    fn consume_the_same_wire_format_without_attaching_a_program() {
        let (mut writer, mut reader) = testing::ring(65536).unwrap();
        let mut report = Report::new(1, Format::Edges).unwrap();
        writer
            .push(&[100u64.to_ne_bytes(), 0u64.to_ne_bytes()].concat())
            .unwrap();
        writer
            .push(&[112u64.to_ne_bytes(), 1u64.to_ne_bytes()].concat())
            .unwrap();
        drain(&mut reader, &mut report).unwrap();
        assert_eq!(reader.published(), reader.producer());
        assert_eq!(report.finish(2, 0).unwrap().p50, 12);
    }

    #[test]
    fn malformed_batch_leaves_the_entire_prefix_unpublished() {
        let (mut writer, mut reader) = testing::ring(65536).unwrap();
        let mut report = Report::new(1, Format::Edges).unwrap();
        writer.push(&[0; 16]).unwrap();
        writer.push(b"short").unwrap();
        assert!(drain(&mut reader, &mut report).is_err());
        assert_eq!(reader.published(), 0);
        reader.rewind();
        assert_eq!(reader.read().unwrap().unwrap().data(), [0; 16]);
    }
}
