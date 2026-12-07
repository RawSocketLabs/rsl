//! `count_prefix` generates the length field and the count expression itself, so a
//! directive that reads, stores, or replaces that machinery on the same field conflicts.
use bnb::bin;

/// Gives a collection two competing count sources.
#[bin]
struct Frame {
    /// Four-bit tag preceding the field under test.
    tag: bnb::u4,

    /// Explicit count competing with the generated prefix.
    n: u8,

    /// Collection with both an explicit count and an implicit prefix.
    #[brw(count_prefix = u16)]
    #[br(count = n)]
    items: Vec<u8>,
}

fn main() {}
