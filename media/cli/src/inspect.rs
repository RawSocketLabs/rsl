//! `rmedia inspect`.

use std::error::Error;
use std::io::Write;
use std::path::PathBuf;

use clap::Args;

use crate::report::Report;

/// Say what is in a file: its tracks, how they are coded, how long they play, and what is damaged
///
/// The frames are not read, so this is fast however large the file is. A damaged file is described as far
/// as it can be read, and what is wrong with it is listed below its tracks. That is not an error unless no
/// track can be read.
#[derive(Args)]
#[expect(clippy::doc_markdown, reason = "people read it in a terminal")]
pub(crate) struct Inspect {
    /// An MP4, QuickTime, Matroska or WebM file, whatever its name
    file: PathBuf,

    /// Print JSON, with exact times
    #[arg(long)]
    json: bool,
}

impl Inspect {
    pub(crate) fn run(&self, out: &mut impl Write) -> Result<(), Box<dyn Error>> {
        let source = media::open(&self.file)?;
        if self.json {
            writeln!(out, "{}", Report::new(&source).to_json()?)?;
        } else {
            write!(out, "{source}")?;
        }
        Ok(())
    }
}
