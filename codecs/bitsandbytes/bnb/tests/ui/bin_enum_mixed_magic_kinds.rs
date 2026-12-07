//! An enum's dispatching magics are read as one type, so a byte string and an integer of
//! the same width cannot be mixed. (This used to panic the macro.)
use bnb::bin;

/// Mixes byte-string and integer dispatch tags in one enum.
#[bin(big)]
enum Mixed {
    /// Alternative selected by integer magic.
    #[bin(magic = 1u8)]
    Int(u8),

    /// Alternative selected by byte-string magic.
    #[bin(magic = b"B")]
    Bytes(u8),
}

fn main() {}
