//! A `#[bitfield]` whose declared fields are wider than the backing integer must be a
//! compile error — otherwise the generated accessors would silently truncate the
//! high fields on write. The width-fit assert is forced by a `const _`, so it fires
//! even though nothing references the type.

use bnb::{bitfield, u4};

/// Packs twelve inferred bits into an eight-bit backing integer.
#[bitfield(u8, bits = msb)]
#[derive(Clone, Copy)]
struct TooWide {
    /// First four bits in the requested layout.
    a: u4,

    /// Second nibble filling the available backing.
    b: u4,

    /// Additional nibble that exceeds the backing width.
    c: u4, // 4 + 4 + 4 = 12 bits do not fit in a u8 backing
}

fn main() {}
