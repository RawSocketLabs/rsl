//! Why there can be no such frame.

use core::error;
use core::fmt;

/// Why there can be no such frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// It would have no width or no height.
    Empty,

    /// Its samples would have this many bits: none, or more than their type has.
    Bits(u8),

    /// What is hidden on the left or at the top would end inside a sample of color.
    Edges,

    /// It would take more bytes than the caller allows, which is this many.
    TooLarge(u64),

    /// There is not enough memory for it.
    Memory,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("a picture has no width or no height"),
            Self::Bits(bits) => write!(f, "samples of {bits} bits don't fit their type"),
            Self::Edges => f.write_str("the edge of a picture cuts through a sample of color"),
            Self::TooLarge(most) => write!(f, "a picture takes more than {most} bytes"),
            Self::Memory => f.write_str("there is not enough memory for a picture"),
        }
    }
}

impl error::Error for Error {}
