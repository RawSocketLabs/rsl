//! List transport headers in transmission order.
//!
//! ```sh
//! cargo run -p media-mpegts --example list_ts -- recording.ts
//! ```

use std::error::Error;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};

use media_mpegts::{Continuity, Packet};

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args_os().nth(1).ok_or("usage: list_ts FILE")?;
    let mut file = BufReader::new(File::open(path)?);
    let mut output = BufWriter::new(io::stdout().lock());
    let mut continuity = Continuity::default();
    let mut bytes = [0; Packet::SIZE];
    let mut offset = 0_u64;
    writeln!(
        output,
        "offset pid counter sequence start payload_bytes pcr_27mhz"
    )?;
    while !file.fill_buf()?.is_empty() {
        file.read_exact(&mut bytes)?;
        let packet = Packet::read(&bytes).map_err(|error| format!("at byte {offset}: {error}"))?;
        write!(
            output,
            "{offset} {:#06x} {} {:?} {} {} ",
            packet.pid(),
            packet.counter(),
            continuity.check(&packet),
            u8::from(packet.starts_unit()),
            packet.payload().len(),
        )?;
        match packet.adaptation().and_then(|field| field.pcr) {
            Some(clock) => writeln!(output, "{}", clock.ticks())?,
            None => writeln!(output, "-")?,
        }
        offset += Packet::SIZE as u64;
    }
    Ok(output.flush()?)
}
