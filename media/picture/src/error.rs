//! Why there can be no such picture.

use core::error;
use core::fmt;

/// Why there can be no such picture.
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

    /// It would be larger than the one it is made from.
    Larger,

    /// It is not known here which red, green and blue are meant by this number.
    Primaries(u8),

    /// It is not known here how values stand for light with this number.
    Transfer(u8),

    /// It is not known here how to make red, green and blue with this number, or not from planes of these sizes.
    Matrix(u8),

    /// It would be HDR, or what it is made from is, and they are not both the same kind of it. Or it would be laid over
    /// white, of which there is no usual one in HDR.
    Hdr,

    /// What says how opaque it is has another size, or is not gray.
    Alpha,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("a picture has no width or no height"),
            Self::Bits(bits) => write!(f, "samples of {bits} bits don't fit their type"),
            Self::Edges => f.write_str("the edge of a picture cuts through a sample of color"),
            Self::TooLarge(most) => write!(f, "a picture takes more than {most} bytes"),
            Self::Memory => f.write_str("there is not enough memory for a picture"),
            Self::Larger => f.write_str("a picture can only be made smaller"),
            Self::Primaries(number) => write!(f, "the color primaries {number} are not supported"),
            Self::Transfer(number) => {
                write!(f, "the transfer characteristics {number} are not supported")
            }
            Self::Matrix(number) => {
                write!(f, "the matrix coefficients {number} are not supported")
            }
            Self::Hdr => f.write_str("a picture can't be changed from or to HDR"),
            Self::Alpha => f.write_str("how opaque a picture is has another size, or is not gray"),
        }
    }
}

impl error::Error for Error {}
