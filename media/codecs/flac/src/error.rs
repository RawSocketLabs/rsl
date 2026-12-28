//! Why a frame could not be decoded, or a setup not be read.

use core::error;
use core::fmt;

use crate::FrameHeader;

/// What went wrong, and in which frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// The header of the frame at fault, if that could be read. It says which samples are lost.
    pub frame: Option<FrameHeader>,

    /// What is wrong.
    pub kind: ErrorKind,
}

/// What is wrong with the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The bytes end before the frame or the setup does. A stream can have more of them. In a packet, which has to
    /// be whole, it is damage.
    Short,

    /// The frame still goes on after more than twice as many bytes as its samples would take as they are. That is
    /// damage, or an encoder that is badly wrong. It keeps a reader from waiting for the end forever.
    TooLong,

    /// The frame was whole, but this many bytes come after it in its packet.
    Extra(usize),

    /// It does not start like a frame does, or like a setup.
    NoStart,

    /// This part has a value that the format forbids or reserves.
    Value(&'static str),

    /// The frame leaves its rate or sample size to the stream info, and none was given.
    NoInfo,

    /// The check of the frame's header does not fit it.
    HeaderSum,

    /// The check of the whole frame does not fit it.
    FrameSum,

    /// A sample of this channel does not fit into the bits that each has. Channels count from 0, and as they are
    /// stored: one of the two can be the difference between left and right.
    Range(u8),
}

impl Error {
    pub(crate) const fn of(frame: Option<FrameHeader>, kind: ErrorKind) -> Self {
        Self { frame, kind }
    }
}

impl ErrorKind {
    /// The same, but of this channel if it is about one.
    pub(crate) fn in_channel(self, index: usize) -> Self {
        match self {
            Self::Range(_) => Self::Range(u8::try_from(index).unwrap_or(u8::MAX)),
            other => other,
        }
    }
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Self::of(None, kind)
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short => f.write_str("the data ends too early"),
            Self::TooLong => f.write_str("the frame does not end"),
            Self::Extra(size) => write!(f, "{size} bytes follow the frame"),
            Self::NoStart => f.write_str("no FLAC starts here"),
            Self::Value(part) => write!(f, "bad value for the {part}"),
            Self::NoInfo => f.write_str("the frame needs the stream info, which is not known"),
            Self::HeaderSum => f.write_str("the checksum of the frame header is wrong"),
            Self::FrameSum => f.write_str("the checksum of the frame is wrong"),
            Self::Range(channel) => write!(f, "a sample of channel {channel} is out of range"),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.frame {
            Some(frame) => write!(f, "{}: {}", frame.number, self.kind),
            None => self.kind.fmt(f),
        }
    }
}

impl error::Error for ErrorKind {}

impl error::Error for Error {}
