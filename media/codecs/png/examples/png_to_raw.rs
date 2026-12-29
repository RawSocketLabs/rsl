//! Decodes `.png` files into the samples of their pixels.
//!
//! Each pixel has gray, or red, green and blue, and then its alpha, if the file says anything of that. A sample of 16
//! bits has its high byte first. That is what `ffmpeg` calls `-f rawvideo`, with a pixel format like `rgba` or
//! `gray16be`. What each file has is printed:
//!
//! ```sh
//! cargo run --release -p media-png --example png_to_raw in.png out.raw
//! ```

use std::error::Error;
use std::io::{self, Write};
use std::time::{Duration, Instant};
use std::{env, fs};

use media_picture::{Frame, Picture, Sample};
use media_png::Decoder;

fn main() -> Result<(), Box<dyn Error>> {
    let paths: Vec<String> = env::args().skip(1).collect();
    let (pairs, []) = paths.as_chunks::<2>() else {
        return Err("usage: png_to_raw FILE NEW [FILE NEW]...".into());
    };
    let mut output = io::stdout().lock();
    let mut time = Duration::ZERO;
    for [from, to] in pairs {
        let file = fs::read(from)?;
        let start = Instant::now();
        let decoded = Decoder::new(1 << 32).decode(&file);
        time += start.elapsed();
        let decoded = match decoded {
            Ok(decoded) => decoded,
            Err(error) => {
                writeln!(output, "{from}: {error}")?;
                continue;
            }
        };
        let bytes = match (&decoded.picture, &decoded.alpha) {
            (Picture::Eight(frame), None) => bytes(frame, None, u8::to_be_bytes),
            (Picture::Sixteen(frame), None) => bytes(frame, None, u16::to_be_bytes),
            (Picture::Eight(frame), Some(Picture::Eight(alpha))) => {
                bytes(frame, Some(alpha), u8::to_be_bytes)
            }
            (Picture::Sixteen(frame), Some(Picture::Sixteen(alpha))) => {
                bytes(frame, Some(alpha), u16::to_be_bytes)
            }
            _ => return Err("the alpha has other samples".into()),
        };
        fs::write(to, bytes)?;
        let format = decoded.picture.format();
        writeln!(
            output,
            "{from}: {} {} {:?}{} {}, {} of {} bytes{}",
            format.width,
            format.height,
            format.layout,
            if decoded.alpha.is_some() {
                " alpha"
            } else {
                ""
            },
            format.luma_bits,
            decoded.size,
            file.len(),
            if decoded.is_damaged { ", damaged" } else { "" },
        )?;
    }
    writeln!(io::stderr(), "decoded in {time:.1?}")?;
    Ok(())
}

/// The samples of each pixel together, with `SIZE` bytes each.
fn bytes<S: Sample, const SIZE: usize>(
    frame: &Frame<S>,
    alpha: Option<&Frame<S>>,
    bytes: fn(S) -> [u8; SIZE],
) -> Vec<u8> {
    let colors = (0..frame.format().layout.planes()).map(|plane| frame.plane(plane));
    let planes: Vec<_> = colors.chain(alpha.map(|alpha| alpha.plane(0))).collect();
    let mut all = Vec::new();
    for y in 0..frame.format().height as usize {
        for x in 0..frame.format().width as usize {
            all.extend(planes.iter().flat_map(|plane| bytes(plane.row(y)[x])));
        }
    }
    all
}
