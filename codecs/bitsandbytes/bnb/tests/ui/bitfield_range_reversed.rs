//! A reversed `#[bits(high..=low)]` range must be a clear, spanned error — not an
//! opaque const-eval "subtract with overflow" panic.
use bnb::bitfield;

/// Declares an explicit range with descending endpoints.
#[bitfield(u16)]
struct Reversed {
    /// Five-bit operation with its range written backwards.
    #[bits(15..=11)] // reversed: ranges are written low..=high (i.e. 11..=15)
    opcode: bnb::u5,

    /// Lower eleven bits with ascending endpoints.
    #[bits(0..=10)]
    rest: bnb::u11,
}

fn main() {}
