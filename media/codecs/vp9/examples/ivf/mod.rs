//! Just the packet boundaries of the VP9 test files.

use std::error::Error;
use std::io::{ErrorKind, Read};

/// Calls `use_packet` until it returns false or the file ends. Holds one packet at a time.
pub(super) fn read(
    mut input: impl Read,
    mut use_packet: impl FnMut(&[u8]) -> Result<bool, Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let mut header = [0; 32];
    input.read_exact(&mut header)?;
    if &header[..12] != b"DKIF\x00\x00\x20\x00VP90" {
        return Err("expected a VP9 IVF file".into());
    }
    let mut packet = Vec::new();
    loop {
        let mut length = [0; 4];
        match input.read_exact(&mut length[..1]) {
            Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(()),
            result => result?,
        }
        input.read_exact(&mut length[1..])?;
        input.read_exact(&mut [0; 8])?;
        let size = usize::try_from(u32::from_le_bytes(length))?;
        if size > 128 << 20 {
            return Err("packet larger than 128 MiB".into());
        }
        packet.resize(size, 0);
        input.read_exact(&mut packet)?;
        if !use_packet(&packet)? {
            return Ok(());
        }
    }
}
