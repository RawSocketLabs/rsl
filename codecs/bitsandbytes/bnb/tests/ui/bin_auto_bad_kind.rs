//! `#[bw(auto_len = <expr>)]` must be `count(<field>)` or `bytes(<field>)`.
use bnb::{WireLen, bin};

/// Rejects an unrecognized measurement in an automatic length expression.
#[bin(big)]
struct Msg {
    /// Length declared with an unsupported measurement function.
    #[bw(auto_len = size(items))]
    n: WireLen<u16>,

    /// Bytes whose count would otherwise supply the length.
    #[br(count = n.to_count())]
    items: Vec<u8>,
}

fn main() {}
