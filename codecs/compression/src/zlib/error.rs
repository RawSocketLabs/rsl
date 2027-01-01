//! Why a stream could not be decoded.

use core::error;
use core::fmt;

use crate::deflate;

/// What is wrong with a zlib stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// It does not start like one. DEFLATE without these two bytes is for [`deflate::Decoder`].
    Header,

    /// It needs a dictionary that both sides know from elsewhere, which this decoder can't be given.
    Dictionary,

    /// The input ends before the stream does.
    Truncated,

    /// The compressed data between the header and the checksum is damaged.
    Deflate(deflate::Error),

    /// The checksum at the end is that of other bytes than those decoded.
    Checksum,

    /// The stream has more bytes in it than this, which is the most that the caller allows.
    TooLong(usize),

    /// This many bytes come after the stream, where nothing should.
    Extra(usize),
}

impl From<deflate::Error> for Error {
    fn from(error: deflate::Error) -> Self {
        match error {
            deflate::Error::Truncated => Self::Truncated,
            error => Self::Deflate(error),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Header => f.write_str("the data does not start like a zlib stream"),
            Self::Dictionary => f.write_str("the zlib stream needs a dictionary"),
            Self::Truncated => f.write_str("the zlib stream ends too early"),
            Self::Deflate(_) => f.write_str("the zlib stream is damaged"),
            Self::Checksum => f.write_str("the checksum of the zlib stream is wrong"),
            Self::TooLong(most) => write!(f, "the zlib stream has more than {most} bytes in it"),
            Self::Extra(size) => write!(f, "{size} bytes follow the zlib stream"),
        }
    }
}

impl error::Error for Error {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Deflate(error) => Some(error),
            _ => None,
        }
    }
}
