// All fields are whole bytes, so the cursor never leaves byte boundaries and the
// bit-stream codec is the wrong tool. The derive must reject this at compile time
// and steer the author to `#[binrw]`/`#[wire]`.
use bnb::BitDecode;

/// Uses the bare bit-level derive for an entirely byte-aligned message.
#[derive(BitDecode)]
struct AllByteAligned {
    /// First complete byte.
    a: u8,

    /// Following two-byte word.
    b: u16,
}

fn main() {}
