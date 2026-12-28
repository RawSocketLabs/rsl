//! Read a synthetic latency record twice and acknowledge it once.
//! Run on Linux with `--features linux`. No BPF program runs here.

use rsl_ebpf::ring::Reader;
use rsl_ebpf::testing;
use std::error::Error;
use std::io::{self, Write};

/// The paired producer sends one native-endian u64 per completed call.
fn duration(reader: &mut Reader) -> Result<u64, Box<dyn Error>> {
    let record = reader.read()?.ok_or("expected a committed event")?;
    let ns = u64::from_ne_bytes(record.data().try_into()?);
    record.consume();
    Ok(ns)
}

fn main() -> Result<(), Box<dyn Error>> {
    let (mut producer, mut reader) = testing::ring(64 * 1024)?;
    producer.push(&125_u64.to_ne_bytes())?;
    let first = duration(&mut reader)?;

    // Simulate a failed write. Nothing has been acknowledged yet.
    reader.rewind();
    let retried = duration(&mut reader)?;
    if retried != first {
        return Err("the replayed event changed".into());
    }

    // The destination accepted the retry. Release the space to the producer.
    let mut out = io::stdout().lock();
    writeln!(out, "received {first} ns, replayed {retried} ns")?;
    out.flush()?;
    reader.publish();
    reader.rewind();
    if reader.read()?.is_some() {
        return Err("an acknowledged event was replayed".into());
    }
    Ok(())
}
