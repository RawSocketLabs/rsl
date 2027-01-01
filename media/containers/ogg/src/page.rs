//! What a reader finds in a file.

use alloc::vec::Vec;
use core::fmt;
use core::ops::Range;

use media_types::Payload;

/// The start of a stream, the packets of one track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stream {
    /// Which stream of its file it is, counted from 0.
    pub index: u32,

    /// Offset of its first page.
    pub at: u64,

    /// The number that all of its pages have, and no other stream of the same file.
    pub serial: u32,
}

/// A page of a stream, whose checksum is right.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "a page can be any of these at the same time"
)]
pub struct Page {
    /// Which stream of its file it belongs to.
    pub stream: u32,

    /// Where it is, with its header.
    pub range: Range<u64>,

    /// Its place among the pages of the stream. Most count from 0.
    pub number: u32,

    /// The granule position: when the last packet that ends on this page is over. In what unit depends on the codec.
    /// `None` if the page says that no packet ends on it.
    pub position: Option<u64>,

    /// The packets that end on this page, those that started on an earlier one included. A packet can be empty.
    pub packets: Vec<Payload>,

    /// Whether pages of this stream are missing right before it, going by the numbers.
    pub is_after_gap: bool,

    /// Whether there was a packet here, or right before, that a part of is missing. It is not among the others, and
    /// comes before all of them. If the packet was on several pages, each of them can say so.
    pub is_after_broken: bool,

    /// Whether a packet goes on in the next page. That is not said of one whose start is missing.
    pub goes_on: bool,

    /// Whether it says that it is the last page of its stream.
    pub is_last: bool,
}

/// Bytes that no stream can use.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Skipped {
    /// Where they are.
    pub range: Range<u64>,

    /// Why nothing was made of them. If there are several reasons, one of them.
    pub reason: Reason,
}

/// Why bytes were passed over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Reason {
    /// They don't start like a page.
    NoPage,

    /// They are pages of a stream whose first page is missing.
    NoStream,

    /// The file ends within a page.
    Truncated,

    /// A page has a wrong checksum.
    Checksum,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::NoPage => "no page starts there",
            Self::NoStream => "the start of their stream is missing",
            Self::Truncated => "the file ends within a page",
            Self::Checksum => "a checksum is wrong",
        })
    }
}

/// The last page of a stream that says when it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct End {
    /// Its granule position. That is where the stream ends, not how long it is.
    pub position: u64,

    /// Offset of the page.
    pub at: u64,

    /// Whether the very last page of the stream, which can be a later one, says that it is the last.
    pub is_last: bool,
}
