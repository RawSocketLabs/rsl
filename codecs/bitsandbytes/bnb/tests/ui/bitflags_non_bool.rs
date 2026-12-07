//! Every `#[bitflags]` field is one flag and must be `bool`.

use bnb::bitflags;

/// Checks that each flag must describe a single boolean bit.
#[bitflags(u8)]
#[derive(Clone, Copy)]
struct F {
    /// Valid boolean flag for comparison.
    a: bool,

    /// Invalid byte-valued flag.
    b: u8, // not a `bool` — each flag is a single bit
}

fn main() {}
