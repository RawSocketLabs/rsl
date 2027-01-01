//! Prints what the headers of an AV1 stream say, a line for each sequence and each frame:
//!
//! ```console
//! $ cargo run -p media-av1 --example headers -- video.obu
//! ```
//!
//! ffmpeg makes such a stream from an MP4 or Matroska file: `ffmpeg -i video.mp4 -c:v copy video.obu`.

use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::sync::Arc;

use media_av1::{Header, Headers, Sequence, Units};

fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = env::args_os().skip(1).peekable();
    let annex_b = arguments.next_if(|arg| arg == "--annex-b").is_some();
    let (Some(path), None) = (arguments.next(), arguments.next()) else {
        return Err("usage: headers [--annex-b] <FILE>".into());
    };
    let stream = fs::read(path)?;
    let mut out = BufWriter::new(io::stdout().lock());
    let mut headers = Headers::new();
    let mut last: Option<Arc<Sequence>> = None;
    let units: &mut dyn Iterator<Item = _> = if annex_b {
        &mut Units::annex_b(&stream)
    } else {
        &mut Units::new(&stream)
    };
    for unit in units {
        let unit = unit?;
        let header = headers.read(&unit);
        let sequence = headers.sequence();
        if let Some(sequence) = sequence
            && last
                .as_ref()
                .is_none_or(|last| !Arc::ptr_eq(last, sequence))
        {
            writeln!(out, "{sequence:?}")?;
        }
        last = sequence.cloned();

        // The sequence is a part of each frame, but it is on a line of its own already.
        match header {
            Ok(Some(Header::New(frame))) => {
                let text = format!("{frame:?}");
                writeln!(
                    out,
                    "{}",
                    text.replace(&format!("{:?}", frame.sequence), "..")
                )?;
            }
            Ok(Some(Header::Again(again))) => {
                let text = format!("{again:?}");
                writeln!(out, "{}", text.replace(&format!("{:?}", again.frame), ".."))?;
            }
            Ok(_) => {}
            Err(error) => writeln!(out, "{:?}: {error}", unit.kind)?,
        }
    }
    out.flush()?;
    Ok(())
}
