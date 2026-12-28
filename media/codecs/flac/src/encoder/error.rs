//! Why something can not be encoded.

use core::error;
use core::fmt;

/// What FLAC can not hold, or what does not fit the rest of the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// FLAC has no way to state this value of the [`Format`](crate::Format).
    Format(&'static str),

    /// There are samples for more or for fewer channels than the format has.
    Channels,

    /// A block has to have [`Encoder::block_size`](crate::Encoder::block_size) samples for each channel, and what is
    /// left at the end fewer than that.
    Length,

    /// This channel has more or fewer samples than the first. Channels count from 0.
    Uneven(u8),

    /// A sample of this channel does not fit into the bits that each has. Channels count from 0.
    Range(u8),

    /// There are more frames than can be numbered.
    TooLong,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format(part) => write!(f, "FLAC can not have this {part}"),
            Self::Channels => f.write_str("the samples are of another number of channels"),
            Self::Length => f.write_str("a block has the wrong number of samples"),
            Self::Uneven(channel) => write!(f, "channel {channel} is not as long as the first"),
            Self::Range(channel) => write!(f, "a sample of channel {channel} is out of range"),
            Self::TooLong => f.write_str("too many samples for one FLAC stream"),
        }
    }
}

impl error::Error for EncodeError {}
