//! **rmedia** — works with media files from the command line.

#![forbid(unsafe_code)]

mod cut;
mod inspect;
mod report;

use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::io::{self, ErrorKind, Write};
use std::iter;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use media::Plain;

use crate::cut::{Cut, Extract, Remux};
use crate::inspect::Inspect;

/// Works with media files.
#[derive(Parser)]
#[command(name = "rmedia", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// What to do.
#[derive(Subcommand)]
enum Command {
    Inspect(Inspect),
    Cut(Cut),
    Remux(Remux),
    Extract(Extract),
}

impl Cli {
    /// Reads the arguments, or says what is wrong with them and exits. They may be names of files that
    /// someone else chose, so they are shown without what could control a terminal.
    fn read() -> Self {
        let plain = |argument: OsString| Plain(&argument.to_string_lossy()).to_string();
        Self::try_parse().unwrap_or_else(|error| {
            let shown = Self::try_parse_from(env::args_os().map(plain));
            shown.err().unwrap_or(error).exit()
        })
    }
}

impl Command {
    fn run(&self, out: &mut impl Write) -> Result<(), Box<dyn Error>> {
        match self {
            Self::Inspect(inspect) => inspect.run(out),
            Self::Cut(cut) => cut.run(out),
            Self::Remux(remux) => remux.run(out),
            Self::Extract(extract) => extract.run(out),
        }
    }
}

// Errors are for people who use the program, so they are one line, without the backtraces and sections
// of a crate such as color-eyre.
#[expect(clippy::print_stderr, reason = "that is where errors go")]
fn main() -> ExitCode {
    let cli = Cli::read();
    let mut out = io::stdout().lock();
    let done = cli.command.run(&mut out);
    let Err(error) = done.and_then(|()| Ok(out.flush()?)) else {
        return ExitCode::SUCCESS;
    };
    // Whoever read the output has seen enough, as `head` does. Faults of files are `media::Error`s.
    let output = error.downcast_ref::<io::Error>();
    if output.is_some_and(|error| error.kind() == ErrorKind::BrokenPipe) {
        return ExitCode::SUCCESS;
    }
    let causes = iter::successors(Some(&*error), |&error| error.source());
    let causes: Vec<_> = causes.map(ToString::to_string).collect();
    eprintln!("rmedia: {}", causes.join(": "));
    ExitCode::FAILURE
}
