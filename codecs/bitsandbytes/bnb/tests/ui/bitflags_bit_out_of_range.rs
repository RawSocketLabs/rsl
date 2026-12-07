//! A `#[flag(N)]` whose bit is out of range for the backing integer is a clear error, not
//! a const shift-overflow deep in generated code.
use bnb::bitflags;

/// Assigns a flag outside an eight-bit backing value.
#[bitflags(u8)]
struct Flags {
    /// First flag with an inferred bit position.
    a: bool,

    /// Flag explicitly placed at position 200.
    #[flag(200)]
    too_high: bool,
}

fn main() {}
