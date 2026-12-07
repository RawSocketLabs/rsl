//! A `#[br(temp)]` field is read into a local but not stored, so on the write side
//! it has no `self` value — it needs `#[bw(calc = …)]`. Omitting it is an error.
use bnb::bin;

/// Leaves the encoder without a source for a temporary count.
#[bin]
struct Frame {
    /// Four-bit tag preceding the count.
    tag: bnb::u4,

    /// Read-only local used to size the payload.
    #[br(temp)]
    count: u16,

    /// Bytes consumed according to the temporary count.
    #[br(count = count)]
    data: Vec<u8>,
}

fn main() {}
