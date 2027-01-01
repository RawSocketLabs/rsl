//! **rmedia** — works with media files from the command line.

#![forbid(unsafe_code)]

mod convert;
mod cut;
mod dash;
mod document;
mod files;
mod hls;
mod inspect;
mod report;
mod rtp;
mod srt;
mod thumbnail;

use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::io::{self, ErrorKind, Write};
use std::iter;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use crypto::RandomSource;
use media::{Action, Plain};
use os_random::OsRandom;

use crate::convert::Convert;
use crate::cut::{Cut, Extract, Remux};
use crate::dash::Dash;
use crate::document::{Output, Run};
use crate::hls::Hls;
use crate::inspect::Inspect;
use crate::rtp::{Rtp, Rtsp};
use crate::srt::Srt;
use crate::thumbnail::Thumbnail;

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
    Hls(Hls),
    Dash(Dash),
    Rtp(Rtp),
    Rtsp(Rtsp),
    Srt(Srt),
    Convert(Convert),
    Thumbnail(Thumbnail),
    Run(Run),
}

/// Fresh per-session identifiers for the streaming drivers.
fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    OsRandom.fill_bytes(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes)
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
    fn run(&self, out: &mut impl Write) -> Result<ExitCode, Box<dyn Error>> {
        let request = match self {
            Self::Inspect(inspect) => return inspect.run(out).map(|()| ExitCode::SUCCESS),
            Self::Run(run) => return run.run(out),
            Self::Rtp(rtp) => return rtp.run(out),
            Self::Rtsp(rtsp) => return rtsp.run(out),
            Self::Srt(srt) => return srt.run(out),
            Self::Cut(cut) => cut.request(),
            Self::Remux(remux) => remux.request(),
            Self::Extract(extract) => extract.request(),
            Self::Hls(hls) => hls.request(),
            Self::Dash(dash) => dash.request(),
            Self::Convert(convert) => convert.request(),
            Self::Thumbnail(thumbnail) => thumbnail.request(),
        }?;
        self.execute(&mut Output::new(out, request))?;
        Ok(ExitCode::SUCCESS)
    }

    fn execute(&self, out: &mut Output<'_>) -> Result<(), Box<dyn Error>> {
        match self {
            Self::Inspect(_) | Self::Run(_) | Self::Rtp(_) | Self::Rtsp(_) | Self::Srt(_) => {
                Err("a saved plan must make a file or directory".into())
            }
            Self::Cut(cut) => cut.run(out),
            Self::Remux(remux) => remux.run(out),
            Self::Extract(extract) => extract.run(out),
            Self::Hls(hls) => hls.run(out),
            Self::Dash(dash) => dash.run(out),
            Self::Convert(convert) => convert.run(out),
            Self::Thumbnail(thumbnail) => thumbnail.run(out),
        }
    }
}

fn is_closed_pipe(error: &media::Error) -> bool {
    error.action == Action::Write
        && matches!(&error.kind, media::ErrorKind::Io(error) if error.kind() == ErrorKind::BrokenPipe)
}

// Errors are for people who use the program, so they are one line, without the backtraces and sections
// of a crate such as color-eyre.
fn main() -> ExitCode {
    let cli = Cli::read();
    let mut out = io::stdout().lock();
    let done = cli.command.run(&mut out);
    let error = match done.and_then(|status| {
        out.flush()?;
        Ok(status)
    }) {
        Ok(status) => return status,
        Err(error) => error,
    };
    // Whoever read the output has seen enough, as `head` does. Faults of files are `media::Error`s.
    let output = error.downcast_ref::<io::Error>();
    if output.is_some_and(|error| error.kind() == ErrorKind::BrokenPipe) {
        return ExitCode::SUCCESS;
    }
    if let Some(wrong) = error.downcast_ref::<clap::Error>() {
        wrong.exit();
    }
    // The new file went into a pipe, and whoever read it has gone. That can be on purpose, but the file is not
    // whole, so it is a failure without a word.
    let closed = error.downcast_ref::<media::Error>();
    if closed.is_some_and(is_closed_pipe) {
        return ExitCode::FAILURE;
    }
    // If even that can't be written, the exit code still says it.
    writeln!(io::stderr(), "rmedia: {}", with_causes(&*error)).ok();
    ExitCode::FAILURE
}

/// What went wrong, and all that led to it, in one line.
fn with_causes(error: &(dyn Error + 'static)) -> String {
    let causes = iter::successors(Some(error), |&error| error.source());
    let causes: Vec<_> = causes.map(ToString::to_string).collect();
    causes.join(": ")
}
