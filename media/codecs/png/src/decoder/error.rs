//! Why something can't be decoded.

use alloc::collections::TryReserveError;
use core::error;
use core::fmt;

/// What is wrong with an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The bytes end before the first row of the image does.
    Short,

    /// It doesn't start as every PNG file does.
    NoStart,

    /// It ends before any image comes.
    NoImage,

    /// This part has a value that the standard forbids.
    Value(&'static str),

    /// The image needs this, and it isn't there.
    Missing(&'static str),

    /// The checksum of the chunk with this name is wrong, and the image can't be decoded without it.
    Checksum([u8; 4]),

    /// The image can't be understood without the chunk with this name, and this crate doesn't know it.
    ///
    /// `CgBI` is one that Apple's tools put into the files of apps, which only their own programs can read.
    UnknownChunk([u8; 4]),

    /// No row of the image can be decoded, as its data is damaged from the start.
    Damaged,

    /// The picture would take more bytes than the caller allows, which is this many.
    OverLimit(u64),

    /// There is not enough memory for the picture.
    Memory,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short => f.write_str("the data ends too early"),
            Self::NoStart => f.write_str("it doesn't start like a PNG file"),
            Self::NoImage => f.write_str("there is no image in it"),
            Self::Value(part) => write!(f, "bad value for the {part}"),
            Self::Missing(part) => write!(f, "the {part} is missing"),
            Self::Checksum(name) => {
                write!(f, "the {} chunk is damaged", name.escape_ascii())
            }
            Self::UnknownChunk(name) => {
                write!(
                    f,
                    "it needs a chunk that is not known, {}",
                    name.escape_ascii()
                )
            }
            Self::Damaged => f.write_str("no part of the image can be decoded"),
            Self::OverLimit(most) => write!(f, "the picture would take more than {most} bytes"),
            Self::Memory => f.write_str("not enough memory for the picture"),
        }
    }
}

/// The size was compared with what is allowed before, so that only memory can be missing.
impl From<media_picture::Error> for Error {
    fn from(_: media_picture::Error) -> Self {
        Self::Memory
    }
}

impl From<TryReserveError> for Error {
    fn from(_: TryReserveError) -> Self {
        Self::Memory
    }
}

impl error::Error for Error {}
