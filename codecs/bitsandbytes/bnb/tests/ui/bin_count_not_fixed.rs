//! A `count`-bearing (variable-length) message implements `BitDecode`/`BitEncode`
//! but NOT `FixedBitLen` — so asking for its const `BIT_LEN` is a compile error.
use bnb::{FixedBitLen, bin};

/// Counted message that cannot promise a compile-time bit length.
#[bin]
struct Msg {
    /// Four-bit message tag.
    tag: bnb::u4,

    /// Runtime number of payload bytes.
    n: u8,

    /// Payload whose width varies with the count.
    #[br(count = n)]
    data: Vec<u8>,
}

fn main() {
    let _ = <Msg as FixedBitLen>::BIT_LEN;
}
