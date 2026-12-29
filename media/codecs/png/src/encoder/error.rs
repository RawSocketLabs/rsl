//! Why a picture can't be a PNG image.

use core::error;
use core::fmt;

use media_picture::Layout;

/// Why a picture can't be a PNG image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// Its planes are neither gray nor red, green and blue.
    Layout(Layout),

    /// Its samples have this many bits, and not 8 or 16.
    Bits(u8),

    /// It has this many samples in a row, or this many rows, and PNG has no such number.
    TooLarge(u32),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Layout(layout) => {
                write!(
                    f,
                    "a PNG image is gray or RGB, and the picture is {layout:?}"
                )
            }
            Self::Bits(bits) => {
                write!(
                    f,
                    "a PNG image has samples of 8 or 16 bits, and the picture has {bits}"
                )
            }
            Self::TooLarge(size) => write!(f, "a PNG image can't be {size} pixels wide or high"),
        }
    }
}

impl error::Error for EncodeError {}
