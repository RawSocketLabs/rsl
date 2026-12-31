//! Decodes a stream of units and writes the samples of its pictures, one plane after the other, as
//! `ffmpeg -f rawvideo` does.
//!
//! ```console
//! $ cargo run --release -p media-av1 --example decode -- clip.obu clip.yuv
//! ```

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
    let mut arguments = env::args_os().skip(1);
    let (Some(from), Some(to)) = (arguments.next(), arguments.next()) else {
        return Err("give a stream and the file to write".into());
    };
    let stream = fs::read(from)?;
    let to = Path::new(&to);
    let folder = to.parent().filter(|path| !path.as_os_str().is_empty());
    let output = NamedTempFile::new_in(folder.unwrap_or(Path::new(".")))?;
    let mut file = BufWriter::new(output);
    let mut decoder = Decoder::new(1 << 30);
    let mut refused = BTreeMap::new();
    let mut count = 0;
    for unit in Units::new(&stream) {
        if let Err(error) = decoder.push(&unit?, None) {
            *refused.entry(error.to_string()).or_insert(0) += 1;
        }
        while let Some(shown) = decoder.next_picture() {
            write(&mut file, &shown, count)?;
            count += 1;
        }
    }
    decoder.finish();
    while let Some(shown) = decoder.next_picture() {
        write(&mut file, &shown, count)?;
        count += 1;
    }
    for (error, units) in refused {
        writeln!(stderr(), "{units} units refused: {error}")?;
    }
    file.into_inner()?.persist_noclobber(to)?;
    writeln!(stdout(), "{count} pictures")?;
    Ok(())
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
