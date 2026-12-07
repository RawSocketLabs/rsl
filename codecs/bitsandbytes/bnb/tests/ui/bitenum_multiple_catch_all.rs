//! A `#[derive(BitEnum)]` may have at most one `#[catch_all]` variant.

use bnb::{BitEnum, u4};

/// Declares two competing destinations for unrecognized values.
#[derive(BitEnum, Clone, Copy)]
#[bit_enum(u4)]
enum E {
    /// Named value encoded as zero.
    A,

    /// First catch-all for an unknown nibble.
    #[catch_all]
    X(u4),

    /// Second catch-all for the same unknown values.
    #[catch_all]
    Y(u4),
}

fn main() {}
