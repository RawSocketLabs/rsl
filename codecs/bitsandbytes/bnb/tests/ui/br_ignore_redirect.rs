//! `ignore` applies to both directions, so it must be written `#[brw(ignore)]`.
//! `#[br(ignore)]` is rejected with a diagnostic pointing at the right spelling.

use bnb::bin;

/// Uses a read-only attribute for a directive that affects both codec directions.
#[bin(big)]
struct X {
    /// Byte retained in the wire representation.
    a: u8,

    /// Annotation intended to be excluded from wire I/O.
    #[br(ignore)]
    note: u32,
}

fn main() {}
