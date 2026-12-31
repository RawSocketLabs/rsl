//! Encodes planar 8-bit YUV 4:2:0 from stdin as H.264 with Annex B start codes on stdout.
//!
//! ```console
//! $ cargo run --release -p media-h264 --example encode -- 320 180 30000 1001 26 60 < clip.yuv > clip.h264
//! ```
//!
//! In place of the width and height, `--like PATH` takes the dimensions,
//! colors, chroma siting and presence of fixed timing from an avcC payload
//! produced by this encoder. Supply the peak rate for variable timing.

use std::env;
use std::error::Error;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};

use media_h264::{Encoder, Sets, Setup, Units};
use media_picture::{Edges, Format, Frame, Layout, Picture, Siting};

/// Match the parameter sets when checking video conversion against raw input.
/// Their encoded sizes count against the encoder's per-picture byte budget.
fn like(path: &str, rate: (u32, u32), qp: u8) -> Result<(Format, Encoder), Box<dyn Error>> {
    // An avcC record from this encoder has one SPS and one PPS, each
    // preceded by a 16-bit length. Do not read a whole movie by mistake.
    const MAX: u64 = 11 + 2 * u16::MAX as u64;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX {
        return Err("the setup is too long for one SPS and one PPS".into());
    }
    let mut sets = Sets::new();
    for unit in Setup::new(&bytes)?.sets {
        sets.add(&unit)?;
    }
    let sequence = sets.sequences().next().ok_or("no sequence parameter set")?;
    let mut format = sequence.format();
    let fixed = sequence
        .usability
        .as_ref()
        .is_some_and(|v| v.timing.is_some());
    let make = if fixed {
        Encoder::new
    } else {
        Encoder::variable
    };
    let mut encoder = make(format, rate, qp)?;

    // An absent chroma location and explicit left siting decode to the
    // same Format but can take a different number of bytes in the SPS.
    if encoder.setup() != bytes && format.siting == Siting::Left {
        format.siting = Siting::Unspecified;
        encoder = make(format, rate, qp)?;
    }
    if encoder.setup() != bytes {
        return Err("the given settings did not reproduce the parameter sets".into());
    }
    Ok((format, encoder))
}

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
    let rate = (n.parse()?, d.parse()?);
    let qp = qp.parse()?;
    let (format, encoder) = if width == "--like" {
        like(height, rate, qp)?
    } else {
        let format = Format::new(width.parse()?, height.parse()?, Layout::Yuv420, 8);
        (format, Encoder::new(format, rate, qp)?)
    };
    let mut encoder = encoder.key_interval(interval);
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
