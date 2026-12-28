//! Encodes an image from standard input as a `.png` file.
//!
//! A pixel is one sample, or red, green and blue. A sample of 16 bits has its high byte first. That is what `ffmpeg`
//! gives with `-f rawvideo` and the pixel formats `gray`, `gray16be`, `rgb24` and `rgb48be`:
//!
//! ```sh
//! ffmpeg -i in.jpg -f rawvideo -pix_fmt rgb24 - |
//!     cargo run --release -p media-png --example raw_to_png 1920 1080 rgb 8 out.png
//! ```

use std::error::Error;
use std::io::{self, Read, Write};
use std::time::Instant;
use std::{env, fs};

use media_picture::{Color, Edges, Format, Frame, Layout, Picture, Sample};
use media_png::Encoder;

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let [width, height, layout, bits, path] = &arguments[..] else {
        return Err("usage: raw_to_png WIDTH HEIGHT gray|rgb 8|16 FILE".into());
    };
    let layout = match layout.as_str() {
        "gray" => Layout::Gray,
        "rgb" => Layout::Rgb,
        _ => return Err("the layout has to be gray or rgb".into()),
    };
    let mut format = Format::new(width.parse()?, height.parse()?, layout, bits.parse()?);
    format.color = Color::SRGB;
    let mut bytes = Vec::new();
    io::stdin().lock().read_to_end(&mut bytes)?;
    let picture = if format.luma_bits == 8 {
        picture::<u8, 1>(format, &bytes, u8::from_be_bytes)?
    } else {
        picture::<u16, 2>(format, &bytes, u16::from_be_bytes)?
    };

    let start = Instant::now();
    let file = Encoder::new().encode(&picture)?;
    let time = start.elapsed();
    fs::write(path, &file)?;
    writeln!(io::stderr(), "{} bytes in {time:.1?}", file.len())?;
    Ok(())
}

/// The picture that samples of `SIZE` bytes make.
fn picture<S: Sample, const SIZE: usize>(
    format: Format,
    bytes: &[u8],
    sample: fn([u8; SIZE]) -> S,
) -> Result<Picture, Box<dyn Error>> {
    let mut frame = Frame::new(format, Edges::default(), 1 << 32)?;
    let planes = format.layout.planes();
    let count = format.width as usize * format.height as usize * planes;
    let (samples, []) = bytes.as_chunks() else {
        return Err("the input ends within a sample".into());
    };
    if samples.len() != count {
        return Err(format!("there are {} samples and not {count}", samples.len()).into());
    }
    for plane in 0..planes {
        let stored = frame.stored_mut(plane).into_samples();
        for (stored, &bytes) in stored
            .iter_mut()
            .zip(samples[plane..].iter().step_by(planes))
        {
            *stored = sample(bytes);
        }
    }
    Ok(frame.into())
}
