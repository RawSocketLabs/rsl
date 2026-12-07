//! A variant with `tag = …` needs the enum to declare the selector via
//! `#[bin(tag = <ctx-param>)]` (the off-wire dispatch source).
use bnb::bin;

/// Uses a context tag without selecting a context parameter for dispatch.
#[bin(big)]
enum E {
    /// Variant whose tag lacks a selector.
    #[bin(tag = 1)]
    A(u8),
}

fn main() {}
