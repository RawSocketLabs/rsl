//! Show which branches a busy loop of this process takes, as the processor
//! recorded them.
//! Run it with the companion Rust object. Few virtual machines have such a
//! record, and the example then says so.

mod history;

use std::collections::BTreeMap;
use std::error::Error;
use std::io::{self, Write};
use std::time::{Duration, Instant};

use history::History;
use rsl_ebpf::branch::Branch;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::Events;
use rsl_ebpf::probe::Symbols;
use rsl_ebpf::program::{Branches, Counter, Hook, ProbeFile, ProgramError, Sampling};
use rsl_ebpf::stack::Frame;

/// The busy loop. Its jump back to the start is the most frequent branch.
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn branches_hot(mut value: u64) -> u64 {
    for _ in 0..1000 {
        value = std::hint::black_box(value.rotate_left(9).wrapping_mul(17));
    }
    branches_mark(value)
}

/// Called after each round of the loop, so that a program can look back. Only
/// this thread calls it, and the sampling follows this thread.
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn branches_mark(value: u64) -> u64 {
    std::hint::black_box(value)
}

/// Recorded branches of one source, by the functions they connect.
#[derive(Default)]
struct Summary {
    /// Events with at least one branch.
    events: usize,

    /// Number of branches from one function to another.
    routes: BTreeMap<(String, String), usize>,

    /// Error of an event without a record.
    error: Option<i64>,
}

impl Summary {
    /// Count the branches of one event.
    fn add(&mut self, event: &History, symbols: &Symbols<'_, '_>) {
        let Ok(count) = usize::try_from(event.count) else {
            self.error = Some(event.count);
            return;
        };
        self.events += usize::from(count > 0);
        let known = |branch: &&Branch| branch.from != 0 || branch.to != 0;
        for branch in event.branches.iter().take(count).filter(known) {
            let route = (name(symbols, branch.from), name(symbols, branch.to));
            *self.routes.entry(route).or_default() += 1;
        }
    }

    /// Print the most frequent branches.
    fn print(&self, out: &mut impl Write, title: &str) -> io::Result<()> {
        writeln!(out, "{title}: {} events with branches", self.events)?;
        if let Some(error) = self.error {
            writeln!(
                out,
                "  no record: {}",
                io::Error::from_raw_os_error(errno(error))
            )?;
        }
        let mut routes: Vec<_> = self.routes.iter().collect();
        routes.sort_by_key(|(_, count)| std::cmp::Reverse(**count));
        for ((from, to), count) in routes.into_iter().take(5) {
            writeln!(out, "{count:>8} {from} -> {to}")?;
        }
        Ok(())
    }
}

/// The number that the C library uses for a negative error of a program.
fn errno(error: i64) -> i32 {
    i32::try_from(-error).unwrap_or(0)
}

/// Function at an address of this process.
fn name(symbols: &Symbols<'_, '_>, address: u64) -> String {
    symbols
        .resolve(Frame::Ip(address))
        .map_or_else(|| "?".into(), |location| location.name.into())
}

/// Whether Linux refused because the machine cannot record branches.
fn is_unsupported(error: &ProgramError) -> bool {
    matches!(error, ProgramError::Io(error)
        if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::EOPNOTSUPP)))
}

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args_os().nth(1).ok_or("usage: branches OBJECT")?;
    let object = std::fs::read(path)?;
    let mut app = Image::parse(&object)?.bind(&Globals::default())?.load()?;
    let mut samples: Events<History> = app.events("SAMPLES")?;
    let mut calls: Events<History> = app.events("CALLS")?;

    let executable = ProbeFile::current()?;
    let elf = executable.image()?;
    let symbols = elf
        .symbols()?
        .with_anchor("branches_hot", branches_hot as *const () as u64)?;
    let mark = executable.function("branches_mark")?;

    let mut out = io::stdout().lock();
    let cycles = Sampling::period(Counter::Cycles, 1_000_000)?.branches(Branches::ANY);
    let _sampling = match Hook::PerfEvent(cycles).install(&mut app, "sample") {
        Ok(link) => link,
        Err(error) if is_unsupported(&error) => {
            writeln!(out, "no branch records on this machine: {error}")?;
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    let _calls = Hook::UProbe(&mark).install(&mut app, "call")?;

    let (mut at_samples, mut at_calls) = (Summary::default(), Summary::default());
    let start = Instant::now();
    let mut value = 1;
    while start.elapsed() < Duration::from_secs(1) {
        value = branches_hot(value);
        while let Some(event) = samples.read()? {
            at_samples.add(&event, &symbols);
        }
        while let Some(event) = calls.read()? {
            at_calls.add(&event, &symbols);
        }
    }
    at_samples.print(&mut out, "samples")?;
    at_calls.print(&mut out, "calls")?;
    Ok(())
}
