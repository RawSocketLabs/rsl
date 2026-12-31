//! Encode successive planar 8-bit YUV 4:2:0 pictures on stdin as an AV1 OBU stream.
//!
//! This raw example leaves chroma siting unspecified. Supply the source
//! transfer function separately.
//! The optional arguments are the quantizer index (default 0, lossless)
//! and the keyframe interval in pictures (default 1).
//!
//! ```console
//! $ cargo run --release -p media-av1 --example av1_encode -- 321 181 < clip.yuv > clip.obu
//! ```

use std::env;
use std::error::Error;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::sync::Arc;

use media_av1::Encoder;
use media_picture::{Edges, Format, Frame, Layout, Picture};

fn main() -> Result<(), Box<dyn Error>> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let (width, height, quantizer, interval) = match args.as_slice() {
        [width, height] => (width, height, 0, 1),
        [width, height, index] => (width, height, index.parse()?, 1),
        [width, height, index, interval] => (width, height, index.parse()?, interval.parse()?),
        _ => return Err("give width height [quantizer [key-interval]]".into()),
    };
    let format = Format::new(width.parse()?, height.parse()?, Layout::Yuv420, 8);
    let mut encoder = Encoder::new(format, quantizer)?.key_interval(interval);
    let mut input = BufReader::new(io::stdin().lock());
    let mut output = BufWriter::new(io::stdout().lock());
    let mut frame = Frame::<u8>::new(format, Edges::default(), u64::MAX)?;
    let mut bytes = Vec::new();
    while !input.fill_buf()?.is_empty() {
        for plane in 0..3 {
            input.read_exact(frame.stored_mut(plane).into_samples())?;
        }
        let picture = Picture::from(frame);
        encoder.encode(&picture, &mut bytes)?;

        // In a raw stream each temporal unit starts with a delimiter.
        output.write_all(&[0x12, 0])?;
        output.write_all(&bytes)?;
        let Picture::Eight(pixels) = picture else {
            unreachable!()
        };
        frame = Arc::try_unwrap(pixels).map_err(|_| "encoder retained the input")?;
    }
    output.flush()?;
    Ok(())
}
