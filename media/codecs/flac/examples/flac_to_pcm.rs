//! Decodes a `.flac` file, writes the samples to standard output and compares their checksum.
//!
//! Each sample takes as many whole bytes as it needs, the lowest first. So for a file of 16 bits it
//! is what `ffmpeg -i in.flac -f s16le -` gives:
//!
//! ```sh
//! cargo run --release -p media-flac --example flac_to_pcm in.flac > out.pcm
//! ```

use std::error::Error;
use std::io::{self, Write};
use std::{env, fs};

use md5::{Digest, Md5};
use media_flac::{Block, Decoder, Setup};

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os().nth(1).ok_or("usage: flac_to_pcm FILE")?;
    let file = fs::read(path)?;
    let setup = Setup::read(&file)?;
    let mut decoder = Decoder::new(setup.info);
    let mut block = Block::new();
    let mut sum = Md5::new();
    let mut bytes = Vec::new();
    let mut output = io::stdout().lock();
    let mut rest = &file[setup.size..];
    while !rest.is_empty() {
        let size = decoder.decode_prefix(rest, &mut block)?;
        rest = &rest[size..];
        bytes.clear();
        block.put_md5_input(&mut bytes);
        sum.update(&bytes);
        output.write_all(&bytes)?;
    }
    match setup.info.md5 {
        Some(md5) if md5[..] != sum.finalize()[..] => Err("the checksum of the samples is wrong")?,
        Some(_) => writeln!(io::stderr(), "the checksum is right")?,
        None => writeln!(io::stderr(), "the file has no checksum")?,
    }
    Ok(())
}
