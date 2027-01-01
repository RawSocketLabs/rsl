//! Lists what is in a WAV file, and reads no more of it than that takes.
//!
//! ```sh
//! cargo run --release -p media-wav --example list_wav sound.wav
//! ```
//!
//! ```text
//! Riff
//! fmt codec 1, 2 channels, 48000 Hz, 16 bits
//! LIST 44..70
//! data 78..1920078
//! ```

use std::error::Error;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::{env, iter};

use media_wav::{DataLength, Event, Reader, Step};

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os().nth(1).ok_or("usage: list_wav FILE")?;
    let mut file = File::open(path)?;
    let mut output = io::stdout().lock();
    let mut reader = Reader::new(file.seek(SeekFrom::End(0))?);
    let (mut at, mut bytes) = (0, Vec::new());
    loop {
        match reader.read(at, &bytes)? {
            Step::Need(range) => {
                at = range.start;
                file.seek(SeekFrom::Start(at))?;
                bytes.resize(usize::try_from(range.end - range.start)?, 0);
                file.read_exact(&mut bytes)?;
            }
            Step::Event(event) => writeln!(output, "{}", describe(&event))?,
            Step::Done => return Ok(()),
        }
    }
}

/// One line about something in the file.
fn describe(event: &Event) -> String {
    match event {
        Event::Header(signature) => format!("{signature:?}"),
        Event::Format(format) => {
            let codec = format.codec().map(|codec| format!("codec {codec}"));
            let channels = format!("{} channels", format.channels);
            let rate = format!("{} Hz", format.rate);
            let bits = format.valid_bits().map(|bits| format!("{bits} bits"));
            let speakers = format.speakers().map(|mask| format!("speakers {mask:#x}"));
            let parts = iter::once(codec.unwrap_or_else(|| "unknown codec".into()))
                .chain([channels, rate])
                .chain(bits)
                .chain(speakers);
            format!("fmt {}", parts.collect::<Vec<_>>().join(", "))
        }
        Event::Data(data) => {
            let place = format!("data {:?}", data.body);
            match data.length {
                DataLength::Stated => place,
                DataLength::Open => format!("{place}, up to the end as its size is not stated"),
                DataLength::Short { missing } => format!("{place}, {missing} bytes are missing"),
                _ => format!("{place}, and not {} bytes as stated", data.stated),
            }
        }
        Event::Chunk(chunk) => format!("{} {:?}", chunk.code, chunk.body),
        Event::Damaged(error) => format!("damaged: {error}"),
        Event::Trailing(at) => format!("other data from byte {at} on"),
        _ => "something else".into(),
    }
}
