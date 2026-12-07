//! The prefix must be a `CountPrefix` type (u8..u128 or a `uN` alias) — a `String`
//! has no defined wire width or length conversion.
use bnb::bin;

/// Checks the allowed wire types for an implicit count prefix.
#[bin]
struct Frame {
    /// Four-bit tag preceding the field under test.
    tag: bnb::u4,

    /// Byte collection with a string declared as its prefix type.
    #[brw(count_prefix = String)]
    items: Vec<u8>,
}

fn main() {}
