//! Option (a): a `#[bin]` enum's "nothing matched" tail is a typed fallback OR a
//! `#[catch_all]`, not both.
use bnb::bin;

/// Provides both kinds of fallback in one tag dispatcher.
#[bin(big)]
enum E {
    /// Variant with a recognized magic byte.
    #[bin(magic = 1u8)]
    A(u8),

    /// Untagged typed fallback.
    B(u8), // a typed fallback...

    /// Second fallback attempting to capture unknown tags.
    #[catch_all]
    C {
        /// Captured tag byte.
        x: u8,
    }, // ...and a catch_all — at most one tail
}

fn main() {}
