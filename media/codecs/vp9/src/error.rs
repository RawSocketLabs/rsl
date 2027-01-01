//! Why the input could not be read.

use core::{error, fmt};

/// A failure to read a packet or a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The packet, header or tile ends early.
    Short,

    /// A superframe index leaves some of its packet unaccounted for.
    Extra,

    /// A field has a value the standard forbids.
    Value(&'static str),

    /// An earlier frame that this one needs is missing.
    NoReference,

    /// The probability tables selected by a frame have not been initialized.
    NoContext,

    /// Decoding this frame would exceed the caller's storage limit in bytes.
    Limit(u64),

    /// An allocation for picture data or decoding state failed.
    Memory,

    /// The frame needs an unimplemented coding tool.
    Unsupported(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short => f.write_str("the VP9 data ends too early"),
            Self::Extra => f.write_str("bytes left over before the VP9 superframe index"),
            Self::Value(part) => write!(f, "invalid VP9 {part}"),
            Self::NoReference => f.write_str("a VP9 reference frame is missing"),
            Self::NoContext => f.write_str("the VP9 probability tables are missing"),
            Self::Limit(bytes) => {
                write!(f, "decoding this VP9 frame needs more than {bytes} bytes")
            }
            Self::Memory => f.write_str("not enough memory for this VP9 frame"),
            Self::Unsupported(tool) => write!(f, "unsupported VP9 {tool}"),
        }
    }
}

impl error::Error for Error {}
