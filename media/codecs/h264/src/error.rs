//! Why something could not be read.

use core::error;
use core::fmt;

/// What is wrong with the input, or what this crate can't do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The bytes end before what they should hold does.
    Short,

    /// A parameter set was whole, but something else comes after it.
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

    /// The standard has it, but this crate can't read it.
    Unsupported(Feature),
}

/// Parts of the standard that this crate can't read. Only the Extended profile and, for the first, the Baseline
/// profile have them, and next to no video uses either.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Feature {
    /// Pictures whose macroblocks are shared out among several slice groups.
    SliceGroups,

    /// Slices of type SP or SI, between which a decoder can switch from one stream to another.
    Switching,

    /// Slices that are split over up to three units.
    Partitions,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short => f.write_str("the data ends too early"),
            Self::Extra => f.write_str("something follows the end of a parameter set"),
            Self::Long(size) => write!(f, "a unit of {size} bytes is too long for its kind"),
            Self::NoStart => f.write_str("no H.264 start code comes first"),
            Self::Version(version) => write!(f, "unknown version {version} of the H.264 setup"),
            Self::Value(part) => write!(f, "bad value for the {part}"),
            Self::TooLarge(width, height) => {
                write!(f, "a picture of {width}x{height} macroblocks is too large")
            }
            Self::NoSequence(id) => write!(f, "sequence parameter set {id} is missing"),
            Self::NoPicture(id) => write!(f, "picture parameter set {id} is missing"),
            Self::Unsupported(feature) => write!(f, "{feature} can't be read"),
        }
    }
}

impl fmt::Display for Feature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SliceGroups => "pictures with several slice groups",
            Self::Switching => "slices of type SP or SI",
            Self::Partitions => "slices in data partitions",
        })
    }
}

impl error::Error for Error {}
