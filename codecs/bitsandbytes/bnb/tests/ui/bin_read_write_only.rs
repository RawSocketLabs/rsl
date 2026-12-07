//! `#[bin]`'s `read_only` and `write_only` are mutually exclusive.

use bnb::bin;

/// Requests mutually exclusive decode-only and encode-only generation.
#[bin(big, read_only, write_only)]
struct X {
    /// Byte that either codec direction would process.
    a: u8,
}

fn main() {}
