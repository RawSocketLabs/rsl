//! The count prefix is available on `#[bin]` only.
use bnb::{BitDecode, BitEncode};

/// Uses a count-prefix directive outside the attribute macro that introduces the count.
#[derive(BitDecode, BitEncode)]
struct Frame {
    /// Four-bit tag preceding the field under test.
    tag: bnb::u4,

    /// Collection requiring a generated length field.
    #[brw(count_prefix = u16)]
    items: Vec<u8>,
}

fn main() {}
