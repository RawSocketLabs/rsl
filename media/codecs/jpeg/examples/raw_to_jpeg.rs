//! Encodes an image from standard input as a `.jpg` file.
//!
//! A pixel is one byte, or red, green and blue. That is what `ffmpeg` gives with `-f rawvideo` and the pixel formats
//! `gray` and `rgb24`. Colors have a sample for every pixel (`full`) or for two by two of them (`half`):
//!
//! ```sh
//! ffmpeg -i in.png -f rawvideo -pix_fmt rgb24 - |
//!     cargo run --release -p media-jpeg --example raw_to_jpeg 1920 1080 rgb half 90 out.jpg
//! ```

use std::error::Error;
use std::io::{self, Read, Write};
use std::time::Instant;
use std::{env, fs};

use media_jpeg::{Chroma, Encoder};
use media_picture::{Color, Edges, Format, Frame, Layout};

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let [width, height, layout, chroma, quality, path] = &arguments[..] else {
        return Err("usage: raw_to_jpeg WIDTH HEIGHT gray|rgb half|full QUALITY FILE".into());
    };
    let layout = match layout.as_str() {
        "gray" => Layout::Gray,
        "rgb" => Layout::Rgb,
        _ => return Err("the layout has to be gray or rgb".into()),
    };
    let chroma = match chroma.as_str() {
        "half" => Chroma::Half,
        "full" => Chroma::Full,
        _ => return Err("the colors have to be half or full".into()),
    };
    let encoder = Encoder::new(quality.parse()?)?.chroma(chroma);

    let mut format = Format::new(width.parse()?, height.parse()?, layout, 8);
    format.color = Color::SRGB;
    let mut frame = Frame::<u8>::new(format, Edges::default(), 1 << 32)?;
    let mut bytes = Vec::new();
    io::stdin().lock().read_to_end(&mut bytes)?;
    let planes = layout.planes();
    let count = format.width as usize * format.height as usize * planes;
    if bytes.len() != count {
        return Err(format!("there are {} bytes and not {count}", bytes.len()).into());
    }
    for plane in 0..planes {
        let stored = frame.stored_mut(plane).into_samples();
        let samples = bytes[plane..].iter().step_by(planes);
        for (stored, &sample) in stored.iter_mut().zip(samples) {
            *stored = sample;
        }
    }
    let picture = frame.into();

    let start = Instant::now();
    let file = encoder.encode(&picture)?;
    let time = start.elapsed();
    fs::write(path, &file)?;
    writeln!(io::stderr(), "{} bytes in {time:.1?}", file.len())?;
    Ok(())
}
