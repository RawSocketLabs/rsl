//! Decodes a stream of units and writes the samples of its pictures, one plane after the other, as
//! `ffmpeg -f rawvideo` does.
//!
//! ```console
//! $ cargo run --release -p media-av1 --example decode -- clip.obu clip.yuv
//! $ cargo run --release -p media-av1 --example decode -- --annex-b --all-layers scalable.obu layers.yuv
//! ```
//!
//! Use `--annex-b` for length-delimited streams and `--all-layers` to include every spatial layer
//! in operating point zero. Without either, the input is low-overhead and the output is the best layer.
//! `--memory BYTES` raises or lowers the 1 GiB limit for decoded pictures and working space.
//! Give `-` as the output to send just the raw samples to standard output. This works even for
//! streams whose decoded pictures would take more space than is available on disk.

use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, BufWriter, Write, stderr, stdout};
use std::path::Path;

use media_av1::{Decoder, Shown, Units};
use media_picture::Picture;
use tempfile::NamedTempFile;

fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = env::args_os().skip(1).peekable();
    let mut annex_b = false;
    let mut all_layers = false;
    let mut most = 1 << 30;
    loop {
        if arguments.next_if(|arg| arg == "--annex-b").is_some() {
            annex_b = true;
        } else if arguments.next_if(|arg| arg == "--all-layers").is_some() {
            all_layers = true;
        } else if arguments.next_if(|arg| arg == "--memory").is_some() {
            let bytes = arguments.next().ok_or("give a number of bytes")?;
            most = bytes.to_str().ok_or("not a number of bytes")?.parse()?;
        } else {
            break;
        }
    }
    let (Some(from), Some(to), None) = (arguments.next(), arguments.next(), arguments.next())
    else {
        return Err(
            "usage: decode [--annex-b] [--all-layers] [--memory BYTES] <STREAM> <OUTPUT>".into(),
        );
    };
    let stream = fs::read(from)?;
    let mut decoder = Decoder::new(most);
    if all_layers {
        decoder = decoder.all_layers();
    }
    let units: &mut dyn Iterator<Item = _> = if annex_b {
        &mut Units::annex_b(&stream)
    } else {
        &mut Units::new(&stream)
    };
    if to == "-" {
        decode(&mut decoder, units, &mut BufWriter::new(stdout().lock()))?;
        return Ok(());
    }
    let to = Path::new(&to);
    let folder = to.parent().filter(|path| !path.as_os_str().is_empty());
    let output = NamedTempFile::new_in(folder.unwrap_or(Path::new(".")))?;
    let mut file = BufWriter::new(output);
    let count = decode(&mut decoder, units, &mut file)?;
    file.into_inner()?.persist_noclobber(to)?;
    writeln!(stdout(), "{count} pictures")?;
    Ok(())
}

fn decode<'a>(
    decoder: &mut Decoder,
    units: impl Iterator<Item = Result<media_av1::Unit<'a>, media_av1::Error>>,
    file: &mut impl Write,
) -> Result<usize, Box<dyn Error>> {
    let mut refused = BTreeMap::new();
    let mut count = 0;
    for unit in units {
        if let Err(error) = decoder.push(&unit?, None) {
            *refused.entry(error.to_string()).or_insert(0) += 1;
        }
        while let Some(shown) = decoder.next_picture() {
            write(file, &shown, count)?;
            count += 1;
        }
    }
    decoder.finish();
    while let Some(shown) = decoder.next_picture() {
        write(file, &shown, count)?;
        count += 1;
    }
    for (error, units) in refused {
        writeln!(stderr(), "{units} units refused: {error}")?;
    }
    file.flush()?;
    Ok(count)
}

fn write(file: &mut impl Write, shown: &Shown, index: usize) -> io::Result<()> {
    if shown.is_damaged {
        writeln!(stderr(), "picture {index} is damaged")?;
    }
    match &shown.picture {
        Picture::Eight(frame) => {
            for plane in 0..frame.format().layout.planes() {
                for row in frame.plane(plane).rows() {
                    file.write_all(row)?;
                }
            }
        }
        Picture::Sixteen(frame) => {
            let mut bytes = Vec::new();
            for plane in 0..frame.format().layout.planes() {
                for row in frame.plane(plane).rows() {
                    bytes.clear();
                    bytes.extend(row.iter().flat_map(|sample| sample.to_le_bytes()));
                    file.write_all(&bytes)?;
                }
            }
        }
    }
    Ok(())
}
