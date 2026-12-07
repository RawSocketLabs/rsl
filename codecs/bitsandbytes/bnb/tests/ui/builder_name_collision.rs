//! A builder field's setter is named after the field, so a field named `build` would
//! collide with the builder's own `build()`.
use bnb::{BitsBuilder, bin};

/// Standalone builder derive with a setter that would shadow finalization.
#[derive(BitsBuilder)]
struct Plain {
    /// Field whose setter conflicts with the final build method.
    build: u8,
}

/// Checks the same setter collision through the message attribute macro.
#[bin(big)]
struct Message {
    /// Ordinary encoded tag.
    tag: u8,

    /// Field whose generated setter would collide with build.
    build: u8,
}

fn main() {}
