//! A `#[bin]` message that uses `#[br(restore_position)]` seeks, so its generated
//! `decode` is bound on `SeekSource`. Decoding through a forward-only
//! `StreamBitReader` (which is `Source` but not `SeekSource`) must be a compile
//! error — not a runtime `NotSeekable` surprise.

use bnb::{bin, StreamBitReader};

/// Message that cannot be decoded from a forward-only stream because it peeks.
#[bin(big)]
#[derive(Debug)]
struct Peeked {
    /// Byte observed while restoring the original position.
    #[br(restore_position)]
    tag: u8,

    /// Byte consumed after the peek.
    body: u8,
}

fn main() {
    let data: &[u8] = &[0x01, 0x02];
    let mut r = StreamBitReader::new(data);
    let _ = Peeked::decode(&mut r);
}
