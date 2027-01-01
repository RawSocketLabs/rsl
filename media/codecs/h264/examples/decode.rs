//! Decodes a stream with start codes (Annex B) and writes the samples of its pictures, one plane after the other, as
//! `ffmpeg -f rawvideo` does.
//!
//! ```console
//! $ cargo run --release -p media-h264 --example decode -- clip.h264 clip.yuv
//! ```

use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write, stderr, stdout};

use media_h264::{Decoder, Sets, Shown, Units};
use media_picture::Picture;

fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = env::args_os().skip(1);
    let (Some(from), Some(to)) = (arguments.next(), arguments.next()) else {
        return Err("give a stream and the file to write".into());
    };
    let stream = fs::read(from)?;
    let mut file = BufWriter::new(File::create(to)?);
    let mut decoder = Decoder::new(Sets::new(), 1 << 30);
    let mut refused = BTreeMap::new();
    let mut count = 0;
    for unit in Units::after_start_codes(&stream)? {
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
    writeln!(stdout(), "{count} pictures")?;
    file.flush()?;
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
