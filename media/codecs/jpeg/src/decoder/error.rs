//! Why something can't be decoded.

use core::error;
use core::fmt;

/// What is wrong with an image, or what this crate can't do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The bytes end before what they should hold does.
    Short,

    /// It doesn't start as every JPEG image does.
    NoStart,

    /// It ends before any image comes. Such files only hold tables for others.
    NoImage,

    /// This part has a value that the standard forbids.
    Value(&'static str),

    /// The image needs this kind of table, and it isn't there.
    Missing(&'static str),

    /// No part of the image can be decoded, as its data is damaged from the start.
    Damaged,

    /// The standard has it, but this crate can't read it.
    Unsupported(Feature),

    /// The picture would take more bytes than the caller allows, which is this many.
    OverLimit(u64),

    /// There is not enough memory for the picture.
    Memory,
}

/// Parts of the standard that this crate can't read or decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Feature {
    /// Images that get finer from scan to scan, as many on the web do.
    Progressive,

    /// Images that are stored exactly. Some are in medical and raw camera files.
    Lossless,

    /// Images in several sizes, of which each depends on the one before.
    Hierarchical,

    /// Arithmetic coding, which hardly any program can read.
    Arithmetic,

    /// Samples with this many bits instead of 8.
    Bits(u8),

    /// Images with this many planes. Those with 4 are for printing.
    Planes(u8),

    /// Color planes that are smaller than the first in a way that [`Layout`](media_picture::Layout) doesn't have.
    Sampling,

    /// Images that say only at the end how high they are.
    LaterHeight,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short => f.write_str("the data ends too early"),
            Self::NoStart => f.write_str("it doesn't start like a JPEG image"),
            Self::NoImage => f.write_str("there is no image in it"),
            Self::Value(part) => write!(f, "bad value for the {part}"),
            Self::Missing(table) => write!(f, "a {table} is missing"),
            Self::Damaged => f.write_str("no part of the image can be decoded"),
            Self::Unsupported(feature) => write!(f, "{feature} are not supported"),
            Self::OverLimit(most) => write!(f, "the picture would take more than {most} bytes"),
            Self::Memory => f.write_str("not enough memory for the picture"),
        }
    }
}

impl fmt::Display for Feature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Progressive => f.write_str("progressive JPEG images"),
            Self::Lossless => f.write_str("lossless JPEG images"),
            Self::Hierarchical => f.write_str("hierarchical JPEG images"),
            Self::Arithmetic => f.write_str("JPEG images with arithmetic coding"),
            Self::Bits(bits) => write!(f, "JPEG images with samples of {bits} bits"),
            Self::Planes(count) => write!(f, "JPEG images with {count} planes"),
            Self::Sampling => f.write_str("JPEG images with color planes of this size"),
            Self::LaterHeight => f.write_str("JPEG images that say their height at the end"),
        }
    }
}

/// Of the reasons that a picture can have, only its size depends on the image once its header has been read.
impl From<media_picture::Error> for Error {
    fn from(error: media_picture::Error) -> Self {
        match error {
            media_picture::Error::TooLarge(most) => Self::OverLimit(most),
            _ => Self::Memory,
        }
    }
}

impl error::Error for Error {}
