//! Why something can not be put into a WAV file.

use core::error;
use core::fmt;

/// What a WAV file can not hold, or what does not fit the rest of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteError {
    /// WAV has no way to state this value of the [`Format`](crate::Format).
    Format(&'static str),

    /// There are more samples than even 64 bits can state the size of.
    TooLong,

    /// There are samples for more or for fewer channels than the format has.
    Channels,

    /// This channel has more or fewer samples than the first. Channels count from 0.
    Uneven(u16),

    /// A sample of this channel does not fit into the bits that each has. Channels count from 0.
    Range(u16),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format(part) => write!(f, "a WAV file can not have this {part}"),
            Self::TooLong => f.write_str("too many samples for a WAV file"),
            Self::Channels => f.write_str("the samples are of another number of channels"),
            Self::Uneven(channel) => {
                write!(f, "channel {channel} is not as long as the first")
            }
            Self::Range(channel) => write!(f, "a sample of channel {channel} is out of range"),
        }
    }
}

impl error::Error for WriteError {}
