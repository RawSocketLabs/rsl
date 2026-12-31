//! Why something could not be read.

use core::error;
use core::fmt;

/// What is wrong with the input, or what this crate can't do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The bytes end before what they should hold does.
    Short,

    /// A header was whole, but something else comes after it.
    Extra,

    /// The setup has a version that is not 1, or doesn't start as one.
    Version(u8),

    /// This part has a value that the standard forbids.
    Value(&'static str),

    /// A frame comes before any sequence header that could be read.
    NoSequence,

    /// Tiles, or a copy of a frame header, come without the header of their frame.
    NoFrame,

    /// A frame depends on others, and one of them is not there, as when a stream starts in the middle.
    NoReference,

    /// A [`TileList`](crate::TileList) needs a camera header and external anchor pictures.
    TileList,

    /// A frame uses this tool of the standard, which this crate doesn't have yet.
    Unsupported(&'static str),

    /// Frames would take more bytes than the caller allows, which is this many.
    OverLimit(u64),

    /// Take the pictures that are ready and give the same unit again.
    OutputFull,

    /// There is not enough memory for a frame.
    Memory,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short => f.write_str("the data ends too early"),
            Self::Extra => f.write_str("something follows the end of a header"),
            Self::Version(version) => write!(f, "unknown version {version} of the AV1 setup"),
            Self::Value(part) => write!(f, "bad value for the {part}"),
            Self::NoSequence => f.write_str("the sequence header is missing"),
            Self::NoFrame => f.write_str("the header of a frame is missing"),
            Self::NoReference => f.write_str("a frame that another depends on is missing"),
            Self::TileList => f.write_str("a tile list needs a camera header and anchor pictures"),
            Self::Unsupported(tool) => write!(f, "{tool} are not supported yet"),
            Self::OverLimit(most) => write!(f, "frames would take more than {most} bytes"),
            Self::OutputFull => {
                f.write_str("take the pictures that are ready before giving another frame")
            }
            Self::Memory => f.write_str("not enough memory for a frame"),
        }
    }
}

impl error::Error for Error {}
