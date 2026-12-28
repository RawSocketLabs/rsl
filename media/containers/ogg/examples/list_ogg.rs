//! Lists the pages of an Ogg file.
//!
//! ```sh
//! cargo run --release -p media-ogg --example list_ogg sound.opus
//! ```
//!
//! ```text
//! stream 0 with serial number 1850440848
//! 0..47 stream 0 page 0: 1 packet, up to 0
//! 47..135 stream 0 page 1: 1 packet, up to 0
//! 135..13756 stream 0 page 2: 50 packets, up to 48000
//! 13756..14177 stream 0 page 3: 1 packet, up to 48312, last
//! ```

use std::error::Error;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::{env, iter};

use media_ogg::{Event, Page, Reader, Step};

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os().nth(1).ok_or("usage: list_ogg FILE")?;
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
        Event::Stream(stream) => {
            format!(
                "stream {} with serial number {}",
                stream.index, stream.serial
            )
        }
        Event::Page(page) => describe_page(page),
        Event::NextFile { at } => format!("another file from byte {at} on"),
        Event::Skipped(skipped) => format!("{:?} skipped: {:?}", skipped.range, skipped.reason),
        _ => "something else".into(),
    }
}

fn describe_page(page: &Page) -> String {
    let packets = match page.packets.len() {
        1 => "1 packet".into(),
        count => format!("{count} packets"),
    };
    let notes = [
        (page.is_after_gap, "pages are missing before it"),
        (page.is_after_broken, "a packet before it is not whole"),
        (page.is_last, "last"),
    ];
    let parts = iter::once(packets)
        .chain(page.position.map(|position| format!("up to {position}")))
        .chain(notes.iter().filter(|note| note.0).map(|note| note.1.into()));
    let parts = parts.collect::<Vec<_>>().join(", ");
    format!(
        "{:?} stream {} page {}: {parts}",
        page.range, page.stream, page.number
    )
}
