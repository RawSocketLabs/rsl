//! Save the options the user chose and the plan actually built for those bytes.

mod compare;
mod names;
mod outcome;
mod request;
mod run;
mod shape;

use std::error::Error;
use std::fmt::Write as _;
use std::io::{self, Write};

use crypto::digest::sha2::sha256::Sha256;
use media::Source;
use serde::{Deserialize, Serialize};

pub(crate) use self::outcome::Forecast;
pub(crate) use self::request::{Request, Selection, Task};
pub(crate) use self::run::Run;
use crate::report;

/// Maximum UTF-8 bytes, including the final newline.
const LIMIT: usize = 16 * 1024 * 1024;

/// A plan contains instructions and observations, never a command line to run.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Document<E> {
    /// Version of the plan format, independent of the executable's version.
    version: u32,

    /// Names and media options with the encoding defaults filled in.
    request: Request,

    /// Identity of the complete file, including bytes the demuxer skipped.
    source: Identity,

    /// What the planner found, down to the tick and byte when known.
    expected: E,

    /// If present, writing the recoverable output still ends with a failure status.
    problem: Option<String>,
}

/// Bound the serialized output as it is produced. A long playlist can
/// exceed the limit even when the media itself fits easily on disk.
#[derive(Default)]
struct Buffer(Vec<u8>);

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() >= LIMIT - self.0.len() {
            return Err(io::Error::other("the JSON plan would exceed 16 MiB"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A byte count and content digest. This does not authenticate a plan.
#[derive(Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    bytes: u64,
    sha256: String,
}

/// A sink for the same checked byte stream as an original file copy.
struct Digest(Sha256);

impl Write for Digest {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .update(bytes)
            .map_err(|_| io::Error::other("input too long for SHA-256"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Identity {
    fn read(source: &Source) -> Result<Self, media::Error> {
        let mut digest = Digest(Sha256::new());
        source.write_original(&mut digest)?;
        let mut sha256 = String::with_capacity(64);
        for byte in digest.0.finalize().as_bytes() {
            write!(sha256, "{byte:02x}").expect("writing to a string");
        }
        Ok(Self {
            bytes: source.size(),
            sha256,
        })
    }
}

/// Destination for the normal text or a single saved plan.
pub(crate) struct Output<'a> {
    /// Standard output, separate from any media written to a pipe.
    pub(crate) text: &'a mut dyn Write,

    /// What to do with a successfully planned job.
    mode: Mode<'a>,
}

/// Only replay checks a previously observed result.
enum Mode<'a> {
    /// Print the normal description.
    Text,

    /// Write a document instead of publishing the output.
    Save(Request),

    /// Proceed only if the source and the new plan match this document.
    Replay {
        /// Checked parameters and source identity.
        saved: &'a Document<serde::de::IgnoredAny>,

        /// The bounded document, to compare the saved result in place.
        bytes: &'a [u8],
    },
}

impl<'a> Output<'a> {
    pub(crate) fn new(text: &'a mut dyn Write, request: Option<Request>) -> Self {
        Self {
            text,
            mode: request.map_or(Mode::Text, Mode::Save),
        }
    }

    /// Called after planning and before publication. True if the JSON is the entire output.
    pub(crate) fn check(
        &mut self,
        source: &Source,
        plan: &impl Forecast,
        problem: Option<&str>,
    ) -> Result<bool, Box<dyn Error>> {
        let mut request = match std::mem::replace(&mut self.mode, Mode::Text) {
            Mode::Text => return Ok(false),
            Mode::Replay { saved, bytes } => {
                if Identity::read(source)? != saved.source {
                    return Err("the input no longer matches the saved SHA-256 digest".into());
                }
                if problem != saved.problem.as_deref() || !compare::matches(bytes, plan.forecast())?
                {
                    return Err(
                        "the planned output has changed. Save a new plan and review it".into(),
                    );
                }
                return Ok(false);
            }
            Mode::Save(request) => request,
        };
        plan.defaults(&mut request.task);
        let document = Document {
            version: 1,
            request,
            source: Identity::read(source)?,
            expected: plan.forecast(),
            problem: problem.map(str::to_owned),
        };
        let mut buffer = Buffer::default();
        serde_json::to_writer_pretty(&mut buffer, &document)?;
        let json = report::terminal_safe(String::from_utf8(buffer.0)?);
        if json.len() >= LIMIT {
            return Err("the JSON plan would exceed 16 MiB".into());
        }
        writeln!(self.text, "{json}")?;
        Ok(true)
    }
}
