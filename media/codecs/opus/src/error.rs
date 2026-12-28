//! Why a packet or a header could not be read.

use core::error;
use core::fmt;

/// What is wrong with the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The bytes end before the packet or the header does.
    Short,

    /// The header was whole, but this many bytes come after it.
    Extra(usize),

    /// It does not start like a header does.
    NoStart,

    /// The header has a version that is not compatible with version 1.
    Version(u8),

    /// This part has a value that the format forbids.
    Value(&'static str),

    /// The header has a matrix that mixes the channels to play from the decoded ones, as family 3 of RFC 8486 does.
    /// That may be fine, but this crate can't do it.
    Matrix,

    /// The bytes of the packet can't be shared out evenly among its frames, which are to have the same size.
    Uneven,

    /// A frame has this many bytes, which is more than the [`Packet::MOST_BYTES`](crate::Packet::MOST_BYTES) that
    /// it may have.
    LargeFrame(usize),

    /// The packet lasts for this many samples, which is more than [`Packet::MOST_SAMPLES`](crate::Packet::MOST_SAMPLES).
    LongPacket(u32),

    /// The packet is fine as far as can be told, but this version of the crate can't decode this part of the codec.
    Unsupported(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short => f.write_str("the data ends too early"),
            Self::Extra(size) => write!(f, "{size} bytes follow the header"),
            Self::NoStart => f.write_str("no Opus header starts here"),
            Self::Version(version) => write!(f, "unknown version {version} of the header"),
            Self::Value(part) => write!(f, "bad value for the {part}"),
            Self::Matrix => f.write_str("channels that are mixed by a matrix can't be read"),
            Self::Uneven => f.write_str("the frames of the packet can't have the same size"),
            Self::LargeFrame(size) => write!(f, "a frame of {size} bytes is too large"),
            Self::LongPacket(samples) => write!(f, "a packet of {samples} samples is too long"),
            Self::Unsupported(part) => write!(f, "{part} can't be decoded yet"),
        }
    }
}

impl error::Error for Error {}
