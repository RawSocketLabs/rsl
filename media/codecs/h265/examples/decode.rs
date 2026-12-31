//! Write visible HEVC planes to stdout. When any plane needs more than eight
//! bits, write every sample as little-endian u16. Stop after one output
//! picture with --first.
//!
//! ```console
//! $ cargo run --release -p media-h265 --example decode -- --first clip.hevc > first.yuv
//! ```

use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, BufWriter, Write};

use media_h265::{Decoder, Sets, Units};
use media_picture::Picture;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let mut first = false;
    let mut most = 512 << 20;
    let mut path = None;
    while let Some(arg) = args.next() {
        if arg == "--first" {
            first = true;
        } else if arg == "--memory" {
            most = args
                .next()
                .and_then(|s| s.to_str()?.parse().ok())
                .ok_or("expected a byte limit")?;
        } else if path.replace(arg).is_some() {
            return Err("usage: decode [--first] [--memory BYTES] INPUT.hevc".into());
        }
    }
    let bytes = fs::read(path.ok_or("expected an Annex B stream")?)?;
    let mut decoder = Decoder::new(Sets::new(), most);
    let mut out = BufWriter::new(io::stdout().lock());
    let mut count = 0u64;
    for (i, unit) in Units::after_start_codes(&bytes)?.enumerate() {
        decoder
            .push(&unit?, None)
            .map_err(|e| format!("unit {}: {e}", i + 1))?;
        while let Some(shown) = decoder.next_picture() {
            write(&mut out, &shown.picture)?;
            count += 1;
            if first {
                out.flush()?;
                return Ok(());
            }
        }
    }
    decoder.finish()?;
    while let Some(shown) = decoder.next_picture() {
        write(&mut out, &shown.picture)?;
        count += 1;
        if first {
            break;
        }
    }
    out.flush()?;
    if count == 0 {
        return Err("no picture to display".into());
    }
    writeln!(io::stderr().lock(), "{count} pictures")?;
    Ok(())
}

fn write(out: &mut impl Write, picture: &Picture) -> io::Result<()> {
    let mut bytes = Vec::new();
    for c in 0..picture.format().layout.planes() {
        match picture {
            Picture::Eight(frame) => {
                for row in frame.plane(c).rows() {
                    out.write_all(row)?;
                }
            }
            Picture::Sixteen(frame) => {
                for row in frame.plane(c).rows() {
                    bytes.clear();
                    bytes.extend(row.iter().flat_map(|sample| sample.to_le_bytes()));
                    out.write_all(&bytes)?;
                }
            }
        }
    }
    Ok(())
}
