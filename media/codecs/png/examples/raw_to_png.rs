//! Encodes an image from standard input as a `.png` file.
//!
//! A pixel is one sample, or red, green and blue, and then how opaque it is with `graya` and `rgba`. A sample of 16 bits
//! has its high byte first. That is what `ffmpeg` gives with `-f rawvideo` and the pixel formats `gray`, `gray16be`,
//! `rgb24`, `rgb48be`, `ya8`, `ya16be`, `rgba` and `rgba64be`:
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
        return Err("usage: raw_to_png WIDTH HEIGHT gray|graya|rgb|rgba 8|16 FILE".into());
    };
    let (layout, has_alpha) = match layout.as_str() {
        "gray" => (Layout::Gray, false),
        "graya" => (Layout::Gray, true),
        "rgb" => (Layout::Rgb, false),
        "rgba" => (Layout::Rgb, true),
        _ => return Err("the layout has to be gray, graya, rgb or rgba".into()),
    };
    let mut format = Format::new(width.parse()?, height.parse()?, layout, bits.parse()?);
    format.color = Color::SRGB;
    let mut bytes = Vec::new();
    io::stdin().lock().read_to_end(&mut bytes)?;
    let (picture, alpha) = if format.luma_bits == 8 {
        pictures::<u8, 1>(format, has_alpha, &bytes, u8::from_be_bytes)?
    } else {
        pictures::<u16, 2>(format, has_alpha, &bytes, u16::from_be_bytes)?
    };

    let start = Instant::now();
    let file = match &alpha {
        Some(alpha) => Encoder::new().encode_with_alpha(&picture, alpha)?,
        None => Encoder::new().encode(&picture)?,
    };
    let time = start.elapsed();
    fs::write(path, &file)?;
    writeln!(io::stderr(), "{} bytes in {time:.1?}", file.len())?;
    Ok(())
}

/// The picture that samples of `SIZE` bytes make, and how opaque it is.
fn pictures<S: Sample, const SIZE: usize>(
    format: Format,
    has_alpha: bool,
    bytes: &[u8],
    sample: fn([u8; SIZE]) -> S,
) -> Result<(Picture, Option<Picture>), Box<dyn Error>> {
    let colors = format.layout.planes();
    let step = colors + usize::from(has_alpha);
    let count = format.width as usize * format.height as usize * step;
    let (samples, []) = bytes.as_chunks() else {
        return Err("the input ends within a sample".into());
    };
    if samples.len() != count {
        return Err(format!("there are {} samples and not {count}", samples.len()).into());
    }
    let fill = |frame: &mut Frame<S>, plane, first: usize| {
        let stored = frame.stored_mut(plane).into_samples();
        for (stored, &bytes) in stored.iter_mut().zip(samples[first..].iter().step_by(step)) {
            *stored = sample(bytes);
        }
    };
    let mut frame = Frame::new(format, Edges::default(), 1 << 32)?;
    for plane in 0..colors {
        fill(&mut frame, plane, plane);
    }
    if !has_alpha {
        return Ok((frame.into(), None));
    }
    let gray = Format::new(format.width, format.height, Layout::Gray, format.luma_bits);
    let mut alpha = Frame::new(gray, Edges::default(), 1 << 32)?;
    fill(&mut alpha, 0, colors);
    Ok((frame.into(), Some(alpha.into())))
}
