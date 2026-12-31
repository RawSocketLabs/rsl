//! List programs, program clocks and elementary streams after reading a transport stream.
//!
//! ```sh
//! cargo run -p media-mpegts --example list_programs -- recording.ts
//! ```

use std::error::Error;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};

use media_mpegts::{Continuity, Packet, Programs, Sequence};

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("usage: list_programs FILE")?;
    let mut file = BufReader::new(File::open(path)?);
    let mut diagnostics = io::stderr().lock();
    let mut history = Continuity::default();
    let mut programs = Programs::default();
    let mut bytes = [0; Packet::SIZE];
    let mut offset = 0_u64;
    while !file.fill_buf()?.is_empty() {
        if let Err(error) = file.read_exact(&mut bytes) {
            if error.kind() != io::ErrorKind::UnexpectedEof {
                return Err(error.into());
            }
            writeln!(diagnostics, "at byte {offset}: incomplete transport packet")?;
            break;
        }
        let packet = Packet::read(&bytes).map_err(|error| format!("at byte {offset}: {error}"))?;
        let sequence = history.check(&packet);
        if matches!(sequence, Sequence::Damaged | Sequence::Gap { .. }) {
            writeln!(
                diagnostics,
                "at byte {offset} on PID {}: {sequence:?}",
                packet.pid()
            )?;
        }
        for result in programs.push(&packet, sequence) {
            if let Err(error) = result {
                writeln!(
                    diagnostics,
                    "at byte {offset} on PID {}: {error}",
                    packet.pid()
                )?;
            }
        }
        offset += Packet::SIZE as u64;
    }
    for (pid, error) in programs.finish() {
        writeln!(diagnostics, "at end on PID {pid}: {error}")?;
    }
    let mut output = io::stdout().lock();
    let pat = programs
        .associations()
        .first()
        .ok_or("no complete program association table")?;
    writeln!(
        output,
        "transport {} version {}",
        pat.transport_stream_id(),
        pat.version()
    )?;
    for entry in programs.entries() {
        let number = entry.number;
        let Some(map) = programs.map(number) else {
            writeln!(output, "program {number} map {} missing", entry.pid)?;
            continue;
        };
        let clock = map
            .pcr_pid()
            .map_or_else(|| "-".into(), |pid| pid.to_string());
        writeln!(output, "program {number} map {} clock {clock}", entry.pid)?;
        for stream in map.streams() {
            writeln!(
                output,
                "  pid {} type {:#04x}",
                stream.pid, stream.stream_type
            )?;
        }
    }
    Ok(())
}
