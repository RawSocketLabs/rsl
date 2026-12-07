//! `codec` applies to a newtype, not an enum — an enum's wire form is its dispatch.
use bnb::bin;

/// Enum given a newtype-only codec directive.
#[bin(codec = bnb::codecs::leb128)]
enum Message {
    /// First alternative carrying an integer.
    A(u64),

    /// Second alternative carrying an integer.
    B(u64),
}

fn main() {}
