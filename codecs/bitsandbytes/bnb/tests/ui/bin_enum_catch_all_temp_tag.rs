//! A `#[catch_all]` variant's first field holds the captured discriminant, so it can't
//! be `#[br(temp)]` (the discriminant would be lost and couldn't round-trip).
use bnb::bin;

/// Checks that a catch-all must retain its captured discriminant.
#[bin(big)]
enum E {
    /// Recognized tag carrying one byte.
    #[bin(magic = 1u8)]
    A(u8),

    /// Fallback with a temporary tag slot.
    #[catch_all]
    Other {
        /// Captured discriminant incorrectly marked temporary.
        #[br(temp)]
        #[bw(calc = 0u8)]
        magic: u8,

        /// Byte following the unrecognized discriminant.
        rest: u8,
    },
}

fn main() {}
