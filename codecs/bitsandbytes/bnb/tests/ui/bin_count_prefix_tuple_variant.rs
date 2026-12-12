//! A count prefix needs a named collection field.
use bnb::bin;

/// Checks that an adjacent count prefix needs a named variant field.
#[bin]
enum Message {
    /// Tuple alternative with a count-prefixed byte vector.
    #[bin(magic = 0x01u8)]
    Data(#[brw(count_prefix = u8)] Vec<u8>),

    /// Named alternative showing an ordinary tagged message.
    #[bin(magic = 0x02u8)]
    Ping {
        /// Sequence byte for the named alternative.
        seq: u8,
    },
}

fn main() {}
