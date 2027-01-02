//! `rmedia inspect`.

use std::error::Error;
use std::io::Write;

use clap::Args;

use crate::files::Place;
use crate::report::Report;

/// Say what is in a file: its tracks or images, how they are coded, how long they play, and what is damaged
///
/// The frames are not decoded. In an MPEG transport stream the first 16 MiB are searched for program maps.
/// An image is read whole. A damaged file is
/// described as far as it can be read, and what is wrong with it is listed below its tracks. That is not an error unless
/// no track can be read. Whether an image is damaged only `rmedia thumbnail` finds out.
#[derive(Args)]
#[expect(clippy::doc_markdown, reason = "people read it in a terminal")]
pub(crate) struct Inspect {
    /// An MP4, QuickTime, Matroska, WebM, MPEG-TS, Ogg, FLAC, WAV, JPEG, PNG, AVIF or HEIC file, whatever its name, or - for one from a pipe
    #[arg(value_parser = Place::parser())]
    file: Place,

    /// Print JSON, with exact times
    #[arg(long)]
    json: bool,
}

impl Inspect {
    pub(crate) fn run(&self, out: &mut impl Write) -> Result<(), Box<dyn Error>> {
        let source = self.file.open(None)?;
        if self.json {
            writeln!(out, "{}", Report::new(&source).to_json()?)?;
        } else {
            write!(out, "{source}")?;
        }
        Ok(())
    }
}
