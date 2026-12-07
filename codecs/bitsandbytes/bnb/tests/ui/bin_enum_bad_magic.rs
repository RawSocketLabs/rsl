//! A `magic` must be a byte-oriented literal with an unambiguous width: a byte string or
//! a width-suffixed unsigned integer. An unsuffixed integer is rejected.
use bnb::bin;

/// Tagged enum whose magic literal does not specify a wire width.
#[bin(big)]
enum E {
    /// Payload selected by the unsuffixed integer tag.
    #[bin(magic = 1)]
    A(u8),
}

fn main() {}
