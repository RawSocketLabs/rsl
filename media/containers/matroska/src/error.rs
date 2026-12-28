//! Why a file could not be read, and where, or why something can't be written.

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

/// Why a [`Writer`](crate::Writer) or an [`Index`](crate::Index) refused something. Nothing was written for
/// it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteError {
    /// The element to copy is itself damaged. The offset counts from the start of its bytes.
    Damaged(Error),

    /// The bytes given are not one whole element of this kind, or not the one described.
    NotThis(Id),

    /// A file must have this, and none was given.
    Missing(Id),

    /// A new track can't say this: the element may not have the value, or would come to mean another one.
    Unstorable(Id),

    /// A file may have only one of these, or this one's value is already taken.
    Duplicate(Id),

    /// More of these than there is room for.
    TooMany(Id),

    /// The element is too large for the file to hold.
    TooLarge(Id),

    /// The writer makes this element itself, or it does not go at the top of a Segment.
    Misplaced(Id),

    /// On a pipe this has to come before the first block.
    Late(Id),

    /// No track has this index.
    UnknownTrack(u32),

    /// The track scales its own times, which this crate does not work out
    /// ([`Track::timestamp_scale`](crate::Track::timestamp_scale)).
    ScaledTrack,

    /// The block is from a file whose ticks have another length.
    OtherTicks,

    /// The time is not a whole number of Segment Ticks.
    BetweenTicks,

    /// The time is too far below zero to be stored: more than 32,768 ticks.
    TimeRange,

    /// The packet has no presentation time.
    Untimed,

    /// Decoded output is to be dropped at both ends of the packet, or too much of it. A block can say so of one
    /// end only.
    Discard,

    /// The packet needs a codec setup besides the first. A track can have only one.
    Setups,

    /// The block changes the codec's state, which the index would have to point to.
    CodecState,
}

impl From<Error> for WriteError {
    fn from(error: Error) -> Self {
        Self::Damaged(error)
    }
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Damaged(_) => f.write_str("the element to copy is damaged"),
            Self::NotThis(id) => write!(f, "the bytes are not the {id} they should be"),
            Self::Missing(id) => write!(f, "a file needs at least one {id}"),
            Self::Unstorable(id) => write!(f, "{id} can't store what it should say"),
            Self::Duplicate(id) => write!(f, "{id} is there already"),
            Self::TooMany(id) => write!(f, "no room for another {id}"),
            Self::TooLarge(id) => write!(f, "{id} is too large"),
            Self::Misplaced(id) => write!(f, "{id} can't be passed through"),
            Self::Late(id) => write!(f, "{id} comes too late for a pipe"),
            Self::UnknownTrack(index) => write!(f, "there is no track {index}"),
            Self::ScaledTrack => f.write_str("the track scales its own times"),
            Self::OtherTicks => f.write_str("the block counts in ticks of another length"),
            Self::BetweenTicks => f.write_str("the time falls between two ticks"),
            Self::TimeRange => f.write_str("the time is too far below zero"),
            Self::Untimed => f.write_str("the packet has no presentation time"),
            Self::Discard => f.write_str("a block can't store what is to be dropped from it"),
            Self::Setups => f.write_str("a track can have only one codec setup"),
            Self::CodecState => f.write_str("blocks that change the codec's state can't be copied"),
        }
    }
}

impl error::Error for WriteError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Damaged(fault) => Some(fault),
            _ => None,
        }
    }
}
