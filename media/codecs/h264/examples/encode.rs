//! Encodes planar 8-bit YUV 4:2:0 from stdin as H.264 with Annex B start codes on stdout.
//!
//! ```console
//! $ cargo run --release -p media-h264 --example encode -- 320 180 30000 1001 26 60 < clip.yuv > clip.h264
//! ```

use std::env;
use std::error::Error;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};

use media_h264::{Encoder, Setup, Units};
use media_picture::{Edges, Format, Frame, Layout, Picture};

fn main() -> Result<(), Box<dyn Error>> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let (args, interval) = match args.as_slice() {
        [rest @ .., value] if rest.len() == 5 => (rest, value.parse()?),
        args => (args, 1),
    };
    let [width, height, n, d, qp] = args else {
        return Err(
            "give width height rate-numerator rate-denominator quantizer [key-interval]".into(),
        );
    };
    let format = Format::new(width.parse()?, height.parse()?, Layout::Yuv420, 8);
    let mut encoder =
        Encoder::new(format, (n.parse()?, d.parse()?), qp.parse()?)?.key_interval(interval);
    let mut input = BufReader::new(io::stdin().lock());
    let mut output = BufWriter::new(io::stdout().lock());
    let mut sample = Vec::new();
    let mut frame = Frame::<u8>::new(format, Edges::default(), u64::MAX)?;
    let size_len = Setup::new(encoder.setup())?.size_len;
    let mut started = false;
    while !input.fill_buf()?.is_empty() {
        for i in 0..3 {
            input.read_exact(frame.stored_mut(i).into_samples())?;
        }
        let picture = Picture::from(frame);
        encoder.encode(&picture, &mut sample)?;
        if !started {
            for unit in Setup::new(encoder.setup())?.sets {
                output.write_all(&[0, 0, 0, 1])?;
                output.write_all(unit.bytes)?;
            }
            started = true;
        }
        for unit in Units::sized(&sample, size_len) {
            output.write_all(&[0, 0, 0, 1])?;
            output.write_all(unit?.bytes)?;
        }
        let Picture::Eight(samples) = picture else {
            unreachable!()
        };
        frame =
            std::sync::Arc::try_unwrap(samples).map_err(|_| "encoder retained the input frame")?;
    }
    if !started {
        return Err("input contained no pictures".into());
    }
    output.flush()?;
    Ok(())
}
