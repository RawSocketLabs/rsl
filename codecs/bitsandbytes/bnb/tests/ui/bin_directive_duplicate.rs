//! A field directive given twice with different values used to keep one of them silently.
//! (A restatement of the same value is the directive once, and `assert` may repeat: its
//! guards run in order.)
use bnb::bin;

/// Names two different count sources in one attribute.
#[bin]
struct SameAttr {
    /// First proposed element count.
    n: u8,

    /// Second proposed element count.
    m: u8,

    /// Collection whose count would be ambiguous.
    #[br(count = n, count = m)]
    items: Vec<u8>,
}

/// Specifies conflicting write calculations on separate attributes.
#[bin]
struct TwoAttrs {
    /// Temporary length with two proposed encoded values.
    #[br(temp)]
    #[bw(calc = 1)]
    #[bw(calc = 2)]
    len: u8,
}

/// Declares two canonical values for one reserved field.
#[bin]
struct TwoReserved {
    /// Byte with competing zero and explicit reserved values.
    #[reserved]
    #[reserved_with(0xFFu8)]
    pad: u8,
}

fn main() {}
