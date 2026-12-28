//! Decodes a `.bit` file, which is what the test files for Opus decoders are, and writes the samples to standard
//! output. They are 32-bit floating-point numbers, the lowest byte first, with those of all channels in turn.
//!
//! Such a file has three things for each packet: its size, the [final range](Decoder::final_range) that the decoder
//! has to end up with, both as 32-bit numbers with the highest byte first, and the packet. The channels are not in it. In
//! place of `mono` or `stereo`, a file with an `OpusHead` can say what they are.
//!
//! ```sh
//! cargo run --release -p media-opus --example opus_to_pcm testvector01.bit stereo > out.pcm
//! ```

use std::error::Error;
use std::io::{self, BufWriter, Write};
use std::{env, fs};

use media_opus::{Block, Decoder, Head};

const USAGE: &str = "usage: opus_to_pcm FILE mono|stereo|HEAD";

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let path = args.next().ok_or(USAGE)?;
    let head = match args.next().as_deref() {
        Some("mono") => Head::mono(),
        Some("stereo") => Head::stereo(),
        Some(path) => Head::read(&fs::read(path)?)?,
        None => Err(USAGE)?,
    };
    let file = fs::read(path)?;
    let mut decoder = Decoder::new(&head);
    let mut block = Block::new();
    let mut output = BufWriter::new(io::stdout().lock());
    let mut rest = &file[..];
    for number in 0.. {
        let Some((size, after)) = rest.split_first_chunk() else {
            break;
        };
        let (range, after) = after.split_first_chunk().ok_or("the file ends too early")?;
        let size = usize::try_from(u32::from_be_bytes(*size))?;
        let (packet, after) = after
            .split_at_checked(size)
            .ok_or("the file ends too early")?;
        rest = after;

        decoder.decode(packet, &mut block)?;
        if decoder.final_range() != u32::from_be_bytes(*range) {
            Err(format!("packet {number} has another final range"))?;
        }
        for index in 0..block.len() {
            for channel in block.channels() {
                output.write_all(&channel[index].to_le_bytes())?;
            }
        }
    }
    output.flush()?;
    Ok(())
}
