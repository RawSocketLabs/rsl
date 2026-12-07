//! A `#[derive(BitEnum)]` with no `#[catch_all]` whose variants do not cover its
//! width must be a compile error — decoding an unknown discriminant via the codec
//! (or a `#[bitfield]` getter) would panic. The diagnostic steers the author to
//! `#[catch_all]` (preserve unknowns, dual-use) or `#[bit_enum(.., closed)]` (assert
//! a closed set).

use bnb::BitEnum;

/// Byte-wide status enum that leaves unnamed values without a decoding policy.
#[derive(BitEnum, Clone, Copy)]
#[bit_enum(u8)]
enum Status {
    /// Success code zero.
    Ok = 0,

    /// Error code one.
    Err = 1,
}

fn main() {}
