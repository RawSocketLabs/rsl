//! Copy one clear audio or video PID to stdout and list the stored
//! timestamps on stderr. Redirect stdout to a new file. If the command
//! fails, discard the partial output.
//!
//! ```sh
//! cargo run -p media-mpegts --example extract_pes -- recording.ts 256 > picture.h264
//! ```

use std::error::Error;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};

use media_mpegts::{Continuity, Packet, Pes, PesEvent, Sequence};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let usage = "usage: extract_pes FILE PID";
    let path = args.next().ok_or(usage)?;
    let pid: u16 = args.next().ok_or(usage)?.to_str().ok_or(usage)?.parse()?;
    let mut reader = Pes::new(pid)?;
    let mut file = BufReader::new(File::open(path)?);
    let mut output = BufWriter::new(io::stdout().lock());
    let mut log = io::stderr().lock();
    let mut history = Continuity::default();
    let mut bytes = [0; Packet::SIZE];
    let mut offset = 0_u64;
    let mut start = 0;
    let mut found = false;
    writeln!(log, "offset stream_id pts_90khz dts_90khz")?;
    while !file.fill_buf()?.is_empty() {
        file.read_exact(&mut bytes)?;
        let at = offset;
        offset += Packet::SIZE as u64;
        let packet = Packet::read(&bytes).map_err(|error| format!("at byte {at}: {error}"))?;
        if packet.pid() != pid {
            continue;
        }
        let sequence = history.check(&packet);
        if matches!(sequence, Sequence::Damaged | Sequence::Gap { .. }) {
            return Err(format!("at byte {at}: {sequence:?}").into());
        }
        if packet.starts_unit() && sequence != Sequence::Duplicate {
            start = at;
        }
        for event in reader.push(&packet, sequence) {
            match event.map_err(|error| format!("at byte {at}: {error}"))? {
                PesEvent::Header(header) => {
                    found = true;
                    writeln!(
                        log,
                        "{start} {:#04x} {} {}",
                        header.stream_id(),
                        time(header.pts()),
                        time(header.dts())
                    )?;
                }
                PesEvent::Data(fragment) => output.write_all(fragment)?,
                PesEvent::End(_) => {}
            }
        }
    }
    reader.finish()?;
    if !found {
        return Err(format!("no PES headers for PID {pid}").into());
    }
    Ok(output.flush()?)
}

fn time(value: Option<u64>) -> String {
    value.map_or_else(|| "-".to_owned(), |ticks| ticks.to_string())
}
