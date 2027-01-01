//! Why a stream could not be decoded.

use core::error;
use core::fmt;

/// What is wrong with a DEFLATE stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The input ends before the stream does.
    Truncated,

    /// A block has the type 3, which is reserved.
    BlockType,

    /// The length of a block that is not compressed differs from the copy of it that comes next.
    StoredLength,

    /// A block describes a code with more symbols than there are: 286 for bytes and lengths, 30 for distances.
    TooManySymbols,

    /// A block describes a code that no encoder can have used: it has more symbols than fit its lengths, leaves some
    /// sequences of bits without a symbol, or has none for the end of the block.
    Code,

    /// The description of a code repeats a length before there is one, or goes on after the last symbol.
    Repeat,

    /// The stream has bits that stand for nothing.
    Symbol,

    /// A repetition starts before the first byte.
    Distance,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Truncated => "the compressed data ends too early",
            Self::BlockType => "a compressed block has a reserved type",
            Self::StoredLength => "the length of a stored block does not fit its copy",
            Self::TooManySymbols => "a compressed block has a code with too many symbols",
            Self::Code => "a compressed block has an impossible code",
            Self::Repeat => "a compressed block repeats a code length where it can't",
            Self::Symbol => "the compressed data has bits without a meaning",
            Self::Distance => "the compressed data repeats something from before its start",
        })
    }
}

impl error::Error for Error {}
