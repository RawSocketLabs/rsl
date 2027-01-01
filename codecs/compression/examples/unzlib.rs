//! Decodes zlib streams from standard input: `unzlib < in > out`.

use std::error::Error;
use std::io::{self, Read, Write};

use compression::zlib::Decoder;
use compression::{Decompressor, Flush};

/// How much is read, and at most written, at once.
const PIECE: usize = 1 << 16;

fn main() -> Result<(), Box<dyn Error>> {
    let mut decoder = Decoder::new(PIECE);
    let mut input = vec![0; PIECE];
    let mut output = Vec::with_capacity(PIECE);
    let mut held = 0;
    let mut flush = Flush::None;
    while !decoder.is_finished() {
        // There can be more to write from what was read already, and there is always room in `input` otherwise.
        if output.len() < PIECE {
            let read = io::stdin().read(&mut input[held..])?;
            held += read;
            if read == 0 {
                flush = Flush::Finish;
            }
        }
        output.clear();
        let progress = decoder.decompress(&input[..held], &mut output, flush)?;
        input.copy_within(progress.consumed..held, 0);
        held -= progress.consumed;
        io::stdout().write_all(&output)?;
    }
    Ok(())
}
