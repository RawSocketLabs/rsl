//! `auto_len = bytes(x)` replays `x`'s own write where the length is written, so `x` must be
//! a field of the message.
use bnb::bin;

/// Checks that a byte-length expression names a real field.
#[bin(big)]
struct Unknown {
    /// Length expression referring to a misspelled field.
    #[bw(auto_len = bytes(bodi))]
    len: bnb::WireLen<u8>,

    /// Existing word whose encoded size could be measured.
    body: u32,
}

fn main() {}
