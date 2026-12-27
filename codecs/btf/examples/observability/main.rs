//! Read trusted, native Linux samples captured by sample.c. See README.md.

#![forbid(unsafe_code)]

mod layout;

use std::error::Error;
use std::io::{self, Write};
use std::path::Path;
use std::{env, fs};

use btf::Btf;
use layout::{Host, Process, Tcp};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1).peekable();
    let path = args
        .next()
        .ok_or("expected raw BTF and sample directories")?;
    if args.peek().is_none() {
        return Err("expected at least one sample directory".into());
    }
    let (host, process, tcp) = {
        let bytes = fs::read(path)?;
        let btf = Btf::parse(&bytes)?;
        (
            Host::resolve(&btf)?,
            Process::resolve(&btf)?,
            Tcp::resolve(&btf)?,
        )
    };

    // Only the three layouts survive setup. Input files were captured together.
    let mut out = io::stdout().lock();
    for dir in args {
        let dir = Path::new(&dir);
        let (uptime, procs, free, unit) = host.read(&fs::read(dir.join("sysinfo"))?)?;
        let (sec, usec, rss, faults) = process.read(&fs::read(dir.join("rusage"))?)?;
        let (state, rtt, window, acked) = tcp.read(&fs::read(dir.join("tcp_info"))?)?;
        writeln!(
            out,
            "{uptime} {procs} {free} {unit} {sec} {usec} {rss} {faults} {state} {rtt} {window} {acked}"
        )?;
    }
    Ok(())
}
