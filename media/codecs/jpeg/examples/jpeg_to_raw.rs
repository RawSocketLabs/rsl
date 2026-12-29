//! Decodes `.jpg` files into the samples of their planes, one plane after the other.
//!
//! That is what `ffmpeg` calls `-f rawvideo`, with a pixel format like `yuvj420p` or `gray`. What each file has is
//! printed:
//!
//! ```sh
//! cargo run --release -p media-jpeg --example jpeg_to_raw in.jpg out.raw
//! ```

use std::error::Error;
use std::io::{self, Write};
use std::time::{Duration, Instant};
use std::{env, fs};

use media_jpeg::Decoder;
use media_picture::Picture;

fn main() -> Result<(), Box<dyn Error>> {
    let paths: Vec<String> = env::args().skip(1).collect();
    let (pairs, []) = paths.as_chunks::<2>() else {
        return Err("usage: jpeg_to_raw FILE NEW [FILE NEW]...".into());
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
        let Picture::Eight(frame) = &decoded.picture else {
            return Err("only samples of 8 bits are known here".into());
        };
        let format = frame.format();
        let mut samples = Vec::new();
        for plane in 0..format.layout.planes() {
            for row in frame.plane(plane).rows() {
                samples.extend_from_slice(row);
            }
        }
        fs::write(to, samples)?;
        writeln!(
            output,
            "{from}: {} {} {:?}, {} of {} bytes{}",
            format.width,
            format.height,
            format.layout,
            decoded.size,
            file.len(),
            if decoded.is_damaged { ", damaged" } else { "" },
        )?;
    }
    writeln!(io::stderr(), "decoded in {time:.1?}")?;
    Ok(())
}
