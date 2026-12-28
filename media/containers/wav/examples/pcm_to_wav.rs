//! Makes a WAV file of samples in a file, and writes it to standard output.
//!
//! The samples have to be signed, with the lowest byte first, each in as few whole bytes as its bits need, and
//! the channels taking turns. That is what `ffmpeg -i in.mp4 -f s16le out.pcm` and the `flac_to_pcm` example of
//! `media-flac` give:
//!
//! ```sh
//! cargo run --release -p media-wav --example pcm_to_wav out.pcm 48000 2 16 > out.wav
//! ```
//!
//! After the bits there can be a number for the speakers, such as 63 for 5.1.

use std::error::Error;
use std::fs::File;
use std::io::{self, Read, Write};
use std::{array, env};

use media_wav::{Format, Layout};

/// How many samples of each channel are in memory at once.
const PART: usize = 4096;

fn main() -> Result<(), Box<dyn Error>> {
    let usage = "usage: pcm_to_wav FILE RATE CHANNELS BITS [SPEAKERS]";
    let args: Vec<String> = env::args().skip(1).collect();
    let [path, rate, channels, bits, speakers @ ..] = &args[..] else {
        return Err(usage.into());
    };
    let format = Format {
        rate: rate.parse()?,
        channels: channels.parse()?,
        bits: bits.parse()?,
        speakers: speakers
            .first()
            .map(|speakers| speakers.parse())
            .transpose()?,
    };
    let mut input = File::open(path)?;
    let size = usize::from(format.bits.div_ceil(8));
    let align = (size * usize::from(format.channels)).max(1);
    let found = input.metadata()?;
    if !found.is_file() || found.len() % align as u64 != 0 {
        return Err("not a file with the same number of samples for each channel".into());
    }
    let samples = found.len() / align as u64;
    let layout = Layout::new(format, samples)?;

    let mut output = io::stdout().lock();
    output.write_all(&layout.start())?;
    let mut left = samples;
    let mut bytes = vec![0; PART * align];
    let mut sound = Vec::new();
    while left > 0 {
        let len = PART.min(usize::try_from(left).unwrap_or(PART));
        let bytes = &mut bytes[..len * align];
        input.read_exact(bytes)?;
        let channels: Vec<Vec<i32>> = (0..usize::from(format.channels))
            .map(|channel| {
                let samples = bytes
                    .chunks(align)
                    .map(|bytes| &bytes[channel * size..][..size]);
                samples.map(read).collect()
            })
            .collect();
        sound.clear();
        layout.put(channels.iter().map(Vec::as_slice), &mut sound)?;
        output.write_all(&sound)?;
        left -= len as u64;
    }
    output.write_all(layout.end())?;
    Ok(())
}

/// A signed number of one to four bytes, the lowest first.
fn read(bytes: &[u8]) -> i32 {
    let unused = 4 - bytes.len();
    let bytes = array::from_fn(|index| index.checked_sub(unused).map_or(0, |index| bytes[index]));
    i32::from_le_bytes(bytes) >> (unused * 8)
}
