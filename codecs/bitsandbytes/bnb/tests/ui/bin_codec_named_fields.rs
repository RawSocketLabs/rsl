//! `codec` is a *per-type* codec — it needs a newtype (a single-field tuple struct),
//! not a named-field struct: there is exactly one inner value the fn pair carries.
use bnb::bin;

/// Named-field struct given a codec intended for a tuple newtype.
#[bin(codec = bnb::codecs::leb128)]
struct Frame {
    /// Named integer that prevents this declaration from being a tuple newtype.
    value: u64,
}

fn main() {}
