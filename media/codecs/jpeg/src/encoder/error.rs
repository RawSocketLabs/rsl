//! Why a picture can't be a JPEG image.

use core::error;
use core::fmt;

use media_picture::{Color, Layout};

/// Why a picture can't be a JPEG image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// The quality is this, and not from 1 to 100.
    Quality(u8),

    /// Its planes are neither gray nor red, green and blue.
    Layout(Layout),

    /// Its samples have this many bits, and not 8.
    Bits(u8),

    /// Its colors are these, and not those of sRGB.
    Color(Color),

    /// It has this many samples in a row, or this many rows, and JPEG has no such number.
    TooLarge(u32),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Quality(quality) => {
                write!(f, "the quality goes from 1 to 100, and this is {quality}")
            }
            Self::Layout(layout) => write!(
                f,
                "a JPEG image is made of a gray or RGB picture, and this is {layout:?}"
            ),
            Self::Bits(bits) => write!(
                f,
                "a JPEG image is made of samples of 8 bits, and the picture has {bits}"
            ),
            Self::Color(color) => write!(
                f,
                "a JPEG image has the colors of sRGB, and the picture has others (primaries {}, transfer {}, {:?} range)",
                color.primaries, color.transfer, color.range
            ),
            Self::TooLarge(size) => write!(f, "a JPEG image can't be {size} pixels wide or high"),
        }
    }
}

impl error::Error for EncodeError {}
