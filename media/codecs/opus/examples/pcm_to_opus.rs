//! Encode one raw block per packet into a decoder test file (RFC 8251).
//!
//! Feed interleaved 48 kHz little-endian f32 samples in complete 960-sample
//! blocks. Include at least 120 samples of silence at the end to flush
//! the transform. Test files carry a final range per packet and no trimming.
//! For a container, use [`Encoder::finish`] to handle a partial last block.
//!
//! ```sh
//! cargo run --release -p media-opus --example pcm_to_opus stereo 128000 < in.pcm > out.bit
//! ```

use std::env;
use std::error::Error;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};

use media_opus::Encoder;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let mut encoder = match args.next().as_deref() {
        Some("mono") => Encoder::mono(),
        Some("stereo") => Encoder::stereo(),
        _ => return Err("expected mono or stereo".into()),
    };
    if let Some(rate) = args.next() {
        encoder = encoder.bitrate(rate.parse()?)?;
    }
    let channels = usize::from(encoder.head().channels());
    let mut planes = vec![vec![0.0; encoder.block_size()]; channels];
    let mut input = BufReader::new(io::stdin().lock());
    let mut output = BufWriter::new(io::stdout().lock());
    let mut packet = Vec::new();
    while !input.fill_buf()?.is_empty() {
        for sample in 0..encoder.block_size() {
            for channel in &mut planes {
                let mut bytes = [0; 4];
                input.read_exact(&mut bytes)?;
                channel[sample] = f32::from_le_bytes(bytes);
            }
        }
        packet.clear();
        encoder.encode(planes.iter().map(Vec::as_slice), &mut packet)?;
        output.write_all(&u32::try_from(packet.len())?.to_be_bytes())?;
        output.write_all(&encoder.final_range().to_be_bytes())?;
        output.write_all(&packet)?;
    }
    output.flush()?;
    Ok(())
}
