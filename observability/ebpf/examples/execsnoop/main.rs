//! Print the process ID, thread name and path for each call to `execve`,
//! including those that fail.
//! Run it with the companion Rust object in an isolated Linux test guest.

mod event;

use std::error::Error;
use std::io::{self, Write};
use std::time::Duration;

use event::Exec;
use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{Events, PerCpuCounters, counter, take};
use rsl_ebpf::program::Hook;

/// One line of output. Any process can choose these names, so escape them.
fn line(event: &Exec) -> String {
    let process = event.identity >> 32;
    format!("{process:<8} {:?} {:?}", event.command, event.filename)
}

fn main() -> Result<(), Box<dyn Error>> {
    let usage = "usage: execsnoop OBJECT [COUNT]";
    let mut args = std::env::args_os().skip(1);
    let object = std::fs::read(args.next().ok_or(usage)?)?;
    let count = args
        .next()
        .map_or(Ok(usize::MAX), |count| count.to_string_lossy().parse())?;
    if args.next().is_some() {
        return Err(usage.into());
    }

    // A process with addresses of 32 bits learns from these types how wide the
    // kernel's own are, and with them the arguments of a system call.
    let types = std::fs::read("/sys/kernel/btf/vmlinux")?;
    let mut app = Image::parse(&object)?
        .bind_for(&Globals::default(), &Btf::parse(&types)?)?
        .load()?;
    let mut events: Events<Exec> = app.events("EVENTS")?;
    let lost: PerCpuCounters = take(&mut app, "LOST")?;
    let _link = Hook::TracePoint {
        category: "syscalls",
        event: "sys_enter_execve",
    }
    .install(&mut app, "exec")?;

    let mut out = io::stdout().lock();
    writeln!(out, "PID      COMMAND FILE")?;
    let mut shown = 0;
    let mut reported = 0;
    while shown < count {
        events.wait(Duration::from_secs(1))?;
        while let Some(event) = events.read()? {
            writeln!(out, "{}", line(&event))?;
            shown += 1;
            if shown == count {
                break;
            }
        }
        let total = counter(&lost, 0)?;
        if total != reported {
            writeln!(io::stderr(), "{} events lost", total - reported)?;
            reported = total;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsl_ebpf::Plain;

    #[test]
    fn a_line_shows_the_process_and_escapes_foreign_text() {
        let mut bytes = [0; size_of::<Exec>()];
        bytes[..8].copy_from_slice(&(42u64 << 32).to_ne_bytes());
        bytes[8..10].copy_from_slice(b"sh");
        bytes[24..32].copy_from_slice(b"/bin/\x1b[m");
        let event = Exec::decode(&bytes).unwrap();
        assert_eq!(line(&event), r#"42       "sh" "/bin/\x1b[m""#);
    }
}
