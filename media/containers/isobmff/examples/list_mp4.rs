//! Lists an MP4 or `QuickTime` file's tracks and packets without reading the frames.
//!
//! `cargo run -p media-isobmff --example list_mp4 -- film.mp4`
//!
//! Standard output has the lines `media/scripts/raw_dump.py` prints, though in the order of the
//! file, so the two can be compared. Anything else worth knowing goes to standard error.

#![expect(clippy::print_stderr, reason = "a command-line program")]

use std::env;
use std::error::Error;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};

use media_isobmff::{Event, Reader, Step, Track};
use media_types::{Edit, Packet, Span};

/// Bytes to read at once. More than an atom's size and code, so that most need no read of their
/// own.
const CHUNK: u64 = 16 << 10;

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os().nth(1).ok_or("usage: list FILE")?;
    let mut file = File::open(path)?;
    let mut out = BufWriter::new(io::stdout().lock());
    let mut reader = Reader::new();
    reader.set_len(file.metadata()?.len());
    let (mut at, mut bytes) = (0, Vec::new());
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
            Step::Event(Event::Track(track)) => {
                print_track(&mut out, &track)?;
                for atom in &track.other {
                    eprintln!("not read: {} at byte {}", atom.code, atom.at);
                }
            }
            Step::Event(Event::Samples(samples)) => {
                for packet in samples.packets() {
                    print_packet(&mut out, &packet)?;
                }
            }
            Step::Event(Event::Damaged(fault)) => eprintln!("skipped: {fault}"),
            Step::Event(Event::Atom(atom)) => {
                eprintln!("not read: {} at byte {}", atom.code, atom.at);
            }
            Step::Event(_) => {}
            Step::Done => return Ok(out.flush()?),
        }
    }
}

fn print_track(out: &mut impl Write, track: &Track) -> io::Result<()> {
    let index = track.index;
    let clock = track.timing.clock.ticks_per_second();
    writeln!(out, "track {index} {clock}")?;
    for edit in &track.timing.edits {
        let (length, speed) = match *edit {
            Edit::Empty(length) => (Some(length), 1.0),
            Edit::Play { length, .. } => (length, 1.0),
            Edit::Hold { length, .. } => (Some(length), 0.0),
            Edit::Scaled { length, rate, .. } => (length, f64::from(rate) / 65_536.0),
        };
        let start = edit
            .start()
            .map_or_else(|| "-".into(), |start| start.to_string());
        let length = length.map_or_else(
            || "-".into(),
            |Span { ticks, clock }| format!("{ticks} {}", clock.ticks_per_second()),
        );
        writeln!(out, "edit {index} {start} {length} {speed:?}")?;
    }
    Ok(())
}

fn print_packet(out: &mut impl Write, packet: &Packet) -> io::Result<()> {
    let or_dash = |value: Option<String>| value.unwrap_or_else(|| "-".into());
    let pts = or_dash(packet.pts.map(|pts| pts.to_string()));
    let dts = or_dash(packet.dts.map(|dts| dts.to_string()));
    let duration = or_dash(packet.duration.map(|duration| duration.to_string()));
    let key = u8::from(packet.key);
    let track = packet.track;
    for range in packet.payload.ranges() {
        let size = range.end - range.start;
        writeln!(
            out,
            "sample {track} {pts} {dts} {duration} {key} {} {size} 0",
            range.start
        )?;
    }
    Ok(())
}
