//! Decode VP9 IVF and write visible planes to stdout, 10 or 12 bits as little-endian u16.
//! Use --first to stop after the first displayed picture.
//!
//! ```console
//! $ ffmpeg -i clip.webm -map 0:v:0 -c copy -copyinkf clip.ivf
//! $ cargo run --release -p media-vp9 --example decode -- --first clip.ivf > first.yuv
//! ```

mod ivf;

use std::env;
use std::error::Error;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write, stdout};

use media_picture::Picture;
use media_vp9::{Decoder, Frames};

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
            return Err("usage: decode [--first] [--memory BYTES] INPUT.ivf".into());
        }
    }
    let file = File::open(path.ok_or("expected a VP9 IVF file")?)?;
    let mut decoder = Decoder::new(most);
    let mut output = BufWriter::new(stdout().lock());
    let mut frames = 0;
    let mut shown = 0;
    ivf::read(BufReader::new(file), |packet| {
        for bytes in Frames::new(packet)? {
            frames += 1;
            let Some(display) = decoder
                .decode(bytes)
                .map_err(|e| format!("frame {frames}: {e}"))?
            else {
                continue;
            };
            for i in 0..3 {
                match &display.picture {
                    Picture::Eight(samples) => {
                        for row in samples.plane(i).rows() {
                            output.write_all(row)?;
                        }
                    }
                    Picture::Sixteen(samples) => {
                        for row in samples.plane(i).rows() {
                            for value in row {
                                output.write_all(&value.to_le_bytes())?;
                            }
                        }
                    }
                }
            }
            shown += 1;
            if first {
                return Ok(false);
            }
        }
        Ok(true)
    })?;
    output.flush()?;
    writeln!(
        std::io::stderr().lock(),
        "{frames} frames, {shown} pictures"
    )?;
    Ok(())
}
