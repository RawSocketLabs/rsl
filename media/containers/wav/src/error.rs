//! Why a file could not be read, and where, or why something can not be put into one.

use core::error;
use core::fmt;

use crate::Code;

/// What is wrong with a file and the byte it is wrong at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// Offset in the file of the chunk at fault.
    pub at: u64,

    /// What is wrong with it.
    pub kind: ErrorKind,
}

impl Error {
    pub(crate) const fn new(at: u64, kind: ErrorKind) -> Self {
        Self { at, kind }
    }
}

/// What is wrong with a file.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// It does not start as a WAV file does.
    NotWav,

    /// These bytes are not the start of a chunk.
    BadChunk,

    /// The file ends before the chunk does.
    Truncated,

    /// There are more chunks than this crate accepts.
    TooManyChunks,

    /// The byte that fills up a chunk of an odd size is missing before this one.
    Unpadded,

    /// The chunk is larger than any of its kind can be.
    TooLarge(Code),

    /// A file needs such a chunk, and before the one with the samples if it is not that itself.
    Missing(Code),

    /// A second chunk of a kind that a file has only one of. It is passed over.
    Duplicate(Code),

    /// The contents of the chunk are not what they have to be.
    BadValue(Code),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "byte {}: ", self.at)?;
        match &self.kind {
            ErrorKind::NotWav => f.write_str("not a WAV file"),
            ErrorKind::BadChunk => f.write_str("no chunk here"),
            ErrorKind::Truncated => f.write_str("the file ends inside a chunk"),
            ErrorKind::TooManyChunks => f.write_str("too many chunks"),
            ErrorKind::Unpadded => f.write_str("a chunk starts at an odd offset"),
            ErrorKind::TooLarge(code) => write!(f, "the {code} chunk is too large"),
            ErrorKind::Missing(code) => write!(f, "the {code} chunk is missing"),
            ErrorKind::Duplicate(code) => write!(f, "a second {code} chunk"),
            ErrorKind::BadValue(code) => write!(f, "the {code} chunk is not valid"),
        }
    }
}

impl error::Error for Error {}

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
