//! Why a file could not be read, and where.

use alloc::string::String;
use core::error;
use core::fmt;

use crate::Id;

/// What went wrong and the byte it went wrong at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// Offset in the source of the element or value at fault.
    pub at: u64,

    /// What is wrong with it.
    pub kind: ErrorKind,
}

impl Error {
    pub(crate) const fn new(at: u64, kind: ErrorKind) -> Self {
        Self { at, kind }
    }
}

/// What is wrong with the input.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// It does not start with an EBML header.
    NotEbml,

    /// It is EBML, but of this type rather than `matroska` or `webm`.
    DocType(String),

    /// Reading it takes a newer version of the format than this crate knows.
    Version(u64),

    /// These bytes are not an element's ID and size.
    BadElement,

    /// An element leaves its size open, which only a Segment or Cluster may do.
    OpenSize(Id),

    /// An element runs past the end of the one that holds it.
    Overrun(Id),

    /// The input ends before the element does.
    Truncated,

    /// An element that has to be held whole is over this crate's limit, in bytes.
    TooLarge(Id),

    /// The file lists more tracks than this crate accepts.
    TooManyTracks,

    /// A required element is absent, or comes later than a reader that never goes back can use it.
    Missing(Id),

    /// An element that may appear once appears again.
    Duplicate(Id),

    /// An element sits where it is not allowed.
    Misplaced(Id),

    /// An element's length or value is not one its definition allows.
    BadValue(Id),

    /// A block's header or lacing does not describe its contents.
    BadBlock,

    /// A block belongs to a track number that no entry declares.
    UnknownTrack(u64),

    /// A time does not fit in 64 bits of nanoseconds.
    TimeRange,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "byte {}: ", self.at)?;
        match &self.kind {
            ErrorKind::NotEbml => f.write_str("not a Matroska file: no EBML header"),
            ErrorKind::DocType(found) => write!(f, "EBML document of type {found:?}, not Matroska"),
            ErrorKind::Version(needed) => write!(f, "needs a reader for version {needed}"),
            ErrorKind::BadElement => f.write_str("no valid element here"),
            ErrorKind::OpenSize(id) => write!(f, "{id} may not leave its size open"),
            ErrorKind::Overrun(id) => write!(f, "{id} runs past the end of its parent"),
            ErrorKind::Truncated => f.write_str("the input ends inside an element"),
            ErrorKind::TooLarge(id) => write!(f, "{id} is too large to hold in memory"),
            ErrorKind::TooManyTracks => f.write_str("too many tracks"),
            ErrorKind::Missing(id) => write!(f, "{id} is missing"),
            ErrorKind::Duplicate(id) => write!(f, "{id} appears more than once"),
            ErrorKind::Misplaced(id) => write!(f, "{id} is not allowed here"),
            ErrorKind::BadValue(id) => write!(f, "{id} has a value it may not have"),
            ErrorKind::BadBlock => f.write_str("the block's header does not match its contents"),
            ErrorKind::UnknownTrack(number) => write!(f, "no track has number {number}"),
            ErrorKind::TimeRange => f.write_str("the time does not fit in 64 bits"),
        }
    }
}

impl error::Error for Error {}
