//! Encodes samples from standard input as a `.flac` file.
//!
//! Each sample takes as many whole bytes as it needs, the lowest first, and the channels take turns. That is what
//! `ffmpeg -i in.wav -f s16le -` gives for 16 bits:
//!
//! ```sh
//! cargo run --release -p media-flac --example pcm_to_flac 48000 2 16 out.flac < in.pcm
//! ```

use std::error::Error;
use std::io::{self, Read};
use std::{env, fs, iter};

use md5::{Digest, Md5};
use media_flac::{Encoder, Format, StreamInfo};

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let [rate, channels, bits, path] = &arguments[..] else {
        return Err("usage: pcm_to_flac RATE CHANNELS BITS FILE".into());
    };
    let format = Format::new(rate.parse()?, channels.parse()?, bits.parse()?);
    let mut encoder = Encoder::new(format)?;
    let mut file = encoder.start();
    let mut sum = Md5::new();

    let sample_size = usize::from(format.bits.div_ceil(8));
    let count = usize::from(format.channels);
    let block_size = (encoder.block_size() * count * sample_size) as u64;
    let mut input = io::stdin().lock();
    let mut channels = vec![Vec::new(); count];
    let info = loop {
        let mut bytes = Vec::new();
        input.by_ref().take(block_size).read_to_end(&mut bytes)?;
        if !bytes.len().is_multiple_of(sample_size * count) {
            return Err("the input ends within a sample".into());
        }
        sum.update(&bytes);
        channels.iter_mut().for_each(Vec::clear);
        let turns = iter::repeat(0..count).flatten();
        for (sample, index) in bytes.chunks_exact(sample_size).zip(turns) {
            // At the top of four bytes, and then shifted down with its sign.
            let mut wide = [0; 4];
            wide[4 - sample_size..].copy_from_slice(sample);
            channels[index].push(i32::from_le_bytes(wide) >> (32 - 8 * sample_size));
        }
        let block = channels.iter().map(Vec::as_slice);
        if (bytes.len() as u64) < block_size {
            break encoder.finish(block, Some(sum.finalize().into()), &mut file)?;
        }
        encoder.encode(block, &mut file)?;
    };
    file[StreamInfo::AT..][..34].copy_from_slice(&info.write()?);
    fs::write(path, file)?;
    Ok(())
}
