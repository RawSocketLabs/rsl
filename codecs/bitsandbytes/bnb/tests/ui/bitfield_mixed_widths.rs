//! A `#[bitfield]` must use one width style throughout: either inferred/`#[bits(N)]`
//! widths (auto-placed) or `#[bits(A..=B)]` ranges (manual), never a mix.

use bnb::{bitfield, u4};

/// Mixes a manual range with a field whose position would be inferred.
#[bitfield(u16, bits = msb)]
#[derive(Clone, Copy)]
struct Mixed {
    /// Byte placed using an explicit bit range.
    #[bits(0..=7)]
    a: u8, // a manual range...

    /// Nibble relying on inferred placement.
    b: u4, // ...mixed with an inferred width
}

fn main() {}
