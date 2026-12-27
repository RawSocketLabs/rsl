//! Lists a Matroska or `WebM` file's tracks and packets without reading the frames.
//!
//! `cargo run -p media-matroska --example list -- film.mkv`
//!
//! Standard output has the lines `media/scripts/raw_dump.py` prints, so the two can be compared.
//! Anything else worth knowing goes to standard error.

#![expect(clippy::print_stderr, reason = "a command-line program")]

use std::env;
use std::error::Error;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};

use media_matroska::{Event, Reader, Step, Track};
use media_types::{Packet, Packing};

/// Bytes to read at once. More than a header needs, so that most need no read of their own.
const CHUNK: u64 = 16 << 10;

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os().nth(1).ok_or("usage: list FILE")?;
    let mut file = File::open(path)?;
    let mut out = BufWriter::new(io::stdout().lock());
    let mut reader = Reader::new();
    reader.set_len(file.metadata()?.len());
    let (mut at, mut bytes) = (0, Vec::new());
    let mut scale = 0;
    loop {
        match reader.read(at, &bytes)? {
            Step::Need(range) => {
                at = file.seek(SeekFrom::Start(range.start))?;
                bytes.clear();
                let wanted = CHUNK.max(range.end - range.start);
                Read::by_ref(&mut file)
                    .take(wanted)
                    .read_to_end(&mut bytes)?;
                if (bytes.len() as u64) < range.end - range.start {
                    return Err("the file got shorter while it was being read".into());
                }
            }
            Step::Event(Event::Info(info)) => scale = info.timestamp_scale,
            Step::Event(Event::Track(track)) => print_track(&mut out, &track, scale)?,
            Step::Event(Event::Block(block)) => {
                for packet in block.packets() {
                    print_packet(&mut out, &packet)?;
                }
            }
            Step::Event(Event::Damaged(fault)) => eprintln!("skipped: {fault}"),
            Step::Event(Event::Element(element)) => {
                eprintln!("not read: {} at byte {}", element.id, element.at);
            }
            Step::Event(_) => {}
            Step::Done => return Ok(out.flush()?),
        }
    }
}

fn print_track(out: &mut impl Write, track: &Track, scale: u32) -> io::Result<()> {
    let timing = &track.timing;
    let (delay, preroll, frame) = (timing.delay, timing.preroll, timing.frame.unwrap_or(0));
    let prefix = match &timing.packing {
        Packing::Whole => String::new(),
        Packing::Stripped(prefix) => hex(prefix),
        other => format!("{other:?}"),
    };
    writeln!(
        out,
        "track {} 1000000000 grain={scale} delay={delay} preroll={preroll} frame={frame} prefix={prefix}",
        track.index
    )
}

fn print_packet(out: &mut impl Write, packet: &Packet) -> io::Result<()> {
    let or_dash = |value: Option<String>| value.unwrap_or_else(|| "-".into());
    let pts = or_dash(packet.pts.map(|pts| pts.to_string()));
    let duration = or_dash(packet.duration.map(|duration| duration.to_string()));
    let key = u8::from(packet.key);
    let discard = i128::from(packet.discard.end) - i128::from(packet.discard.start);
    let track = packet.track;
    for range in packet.payload.ranges() {
        let size = range.end - range.start;
        writeln!(
            out,
            "sample {track} {pts} - {duration} {key} {} {size} {discard}",
            range.start
        )?;
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::new(), |hex, byte| hex + &format!("{byte:02x}"))
}
