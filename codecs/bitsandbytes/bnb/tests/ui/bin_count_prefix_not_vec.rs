//! `count_prefix` reads a prefix and sizes the elements it counts — that only makes
//! sense on a `Vec<_>` field. Any other type is an error.
use bnb::bin;

/// Checks that automatic element counts require a collection.
#[bin]
struct Frame {
    /// Four-bit tag preceding the field under test.
    tag: bnb::u4,

    /// Scalar given the collection-only count prefix.
    #[brw(count_prefix = u16)]
    value: u32,
}

fn main() {}
