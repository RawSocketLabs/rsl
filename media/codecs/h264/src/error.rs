//! Why something could not be read.

use core::error;
use core::fmt;

/// What is wrong with the input, or what this crate can't do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The bytes end before what they should hold does.
    Short,

    /// A parameter set or a slice was whole, but something else comes after it.
    Extra,

    /// A unit has this many bytes, which none of its kind needs: a picture parameter set over 4096, or another one of
    /// 256 MiB or more.
    Long(usize),

    /// Neither a start code nor zeros come first, so this is no stream of the kind that Annex B describes.
    NoStart,

    /// The setup has a version that is not compatible with version 1.
    Version(u8),

    /// This part has a value that the standard forbids.
    Value(&'static str),

    /// A picture would have so many macroblocks in a row and in a column, which is more than any level allows.
    TooLarge(u32, u32),

    /// A picture parameter set needs the sequence parameter set with this number, and there was none so far.
    NoSequence(u8),

    /// A slice needs the picture parameter set with this number, and there was none so far.
    NoPicture(u8),

    /// A slice depends on other pictures, and there is none, as when a stream starts in the middle.
    NoReference,

    /// The standard has it, but this crate can't read it.
    Unsupported(Feature),

    /// Pictures would take more bytes than the caller allows, which is this many.
    OverLimit(u64),

    /// There is not enough memory for a picture.
    Memory,
}

/// Parts of the standard that this crate can't read or decode.
///
/// Slice groups, switching and partitions are only in the Baseline and Extended profiles, and next to no video uses
/// them. The headers of all other slices can be read, even if a [`Decoder`](crate::Decoder) can't decode them yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Feature {
    /// Pictures whose macroblocks are shared out among several slice groups.
    SliceGroups,

    /// Slices of type SP or SI, between which a decoder can switch from one stream to another.
    Switching,

    /// Slices that are split over up to three units.
    Partitions,

    /// Slices of type B, whose blocks can depend on two pictures at once. Only decoding needs it.
    Bidirectional,

    /// Pictures that are one field of a frame, or have macroblocks that may be. Only decoding needs it.
    Fields,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short => f.write_str("the data ends too early"),
            Self::Extra => f.write_str("something follows the end of a parameter set or slice"),
            Self::Long(size) => write!(f, "a unit of {size} bytes is too long for its kind"),
            Self::NoStart => f.write_str("no H.264 start code comes first"),
            Self::Version(version) => write!(f, "unknown version {version} of the H.264 setup"),
            Self::Value(part) => write!(f, "bad value for the {part}"),
            Self::TooLarge(width, height) => {
                write!(f, "a picture of {width}x{height} macroblocks is too large")
            }
            Self::NoSequence(id) => write!(f, "sequence parameter set {id} is missing"),
            Self::NoPicture(id) => write!(f, "picture parameter set {id} is missing"),
            Self::NoReference => f.write_str("the pictures that a slice depends on are missing"),
            Self::Unsupported(feature) => write!(f, "{feature} are not supported"),
            Self::OverLimit(most) => write!(f, "pictures would take more than {most} bytes"),
            Self::Memory => f.write_str("not enough memory for a picture"),
        }
    }
}

impl fmt::Display for Feature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SliceGroups => "pictures with several slice groups",
            Self::Switching => "slices of type SP or SI",
            Self::Partitions => "slices in data partitions",
            Self::Bidirectional => "slices of type B",
            Self::Fields => "interlaced pictures",
        })
    }
}

/// Of the reasons that a picture can have, only its size depends on the stream once its parameter set has been read.
impl From<media_picture::Error> for Error {
    fn from(error: media_picture::Error) -> Self {
        match error {
            media_picture::Error::TooLarge(most) => Self::OverLimit(most),
            _ => Self::Memory,
        }
    }
}

impl error::Error for Error {}
