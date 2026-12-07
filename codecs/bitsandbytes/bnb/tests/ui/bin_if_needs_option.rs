//! `#[br(if(...))]` makes a field conditional, so it must be an `Option<_>`.
use bnb::bin;

/// Declares conditional input without storage for an absent value.
#[bin]
struct Frame {
    /// Nibble controlling whether a value follows.
    flag: bnb::u4,

    /// Required scalar incorrectly marked conditional.
    #[br(if(flag != bnb::u4::new(0)))]
    value: u16,
}

fn main() {}
