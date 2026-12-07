//! A codec newtype is variable-length (no `FixedBitLen`), so a parent that would
//! otherwise be fixed-width can't sum its bits: the fix is `#[brw(variable)]` on the
//! field (or, for a genuinely fixed codec, a manual one-line `FixedBitLen` impl).
use bnb::bin;

/// Variable-length LEB128 integer nested in a fixed-layout parent.
#[bin(codec = bnb::codecs::leb128)]
#[derive(Debug, PartialEq)]
struct Varint(u64);

/// Fixed-layout parent missing the marker for a variable-width member.
#[bin(big)]
#[derive(Debug, PartialEq)]
struct Frame {
    /// Tag preceding the variable-width field.
    kind: u8,

    /// LEB128 value incorrectly treated as fixed-width.
    length: Varint, // ← missing #[brw(variable)]

    /// Check word following the variable-width field.
    crc: u16,
}

fn main() {}
