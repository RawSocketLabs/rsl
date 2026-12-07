//! `count_prefix` injects a *named* length field; a tuple variant's fields are
//! positional, so there is nowhere to put it — use a struct-style variant.
use bnb::bin;

/// Checks that an injected length prefix needs a named variant field.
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
