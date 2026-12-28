//! How uncompressed sound is stored.

/// How the values of uncompressed sound are stored: each in as few whole bytes as it needs, and for every
/// moment one of each channel in turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pcm {
    /// What the bits of a value mean.
    pub values: Values,

    /// How many bits a value has: 8, 16, 24, 32 or 64.
    pub bits: u8,

    /// Whether the highest byte of a value comes first. `false` if there is only one.
    pub big_endian: bool,
}

/// What the bits of a value of uncompressed sound mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Values {
    /// A whole number in two's complement. Silence is 0.
    Signed,

    /// A whole number from 0 on. Silence is in the middle: 128 with 8 bits.
    Unsigned,

    /// An IEEE 754 number, usually from -1 to 1. Silence is 0.
    Float,
}

impl Pcm {
    /// Values of this many bits. `None` if there are none such: whole numbers have 8, 16, 24, 32 or 64, and others
    /// 32 or 64.
    #[must_use]
    pub const fn new(values: Values, bits: u8, big_endian: bool) -> Option<Self> {
        let is_known = match values {
            Values::Signed | Values::Unsigned => matches!(bits, 8 | 16 | 24 | 32 | 64),
            Values::Float => matches!(bits, 32 | 64),
        };
        if !is_known {
            return None;
        }
        Some(Self {
            values,
            bits,
            big_endian: big_endian && bits > 8,
        })
    }

    /// How many bytes a value takes.
    #[must_use]
    pub const fn bytes(self) -> u8 {
        self.bits / 8
    }
}
