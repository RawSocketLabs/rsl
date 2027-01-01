//! Byte ranges and exact presentation boundaries of a single media file.

use alloc::vec::Vec;
use core::ops::Range;

use crate::Span;

/// Byte ranges a player can fetch individually, in presentation order.
///
/// Use [`Self::default`] for an empty layout with no separate initialization
/// section. These are stored values. A container writer determines which
/// boundaries can be decoded and which ranges need to be combined.
///
/// ```
/// use media_types::{Clock, Segment, Segments, Span};
///
/// let mut layout = Segments::default();
/// let end = Span::new(90_090, Clock::per_second(90_000));
/// layout.media.push(Segment::new(0..18_800, end));
/// assert!(layout.initialization.is_empty());
/// assert_eq!(layout.media[0].end.to_duration().as_millis(), 1001);
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Segments {
    /// File offsets of a separate initialization section, end excluded.
    /// For fragmented MP4 this covers the file type and movie boxes.
    /// Use `0..0` when each segment carries its own initialization.
    pub initialization: Range<u64>,

    /// Playable ranges. Each can contain several fragments or groups of pictures.
    pub media: Vec<Segment>,
}

/// One interval of a presentation that can be fetched in a single request.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Segment {
    /// Absolute file offsets, end excluded.
    pub bytes: Range<u64>,

    /// Cumulative presentation time at the end of this segment.
    /// The first starts at zero. Subtract adjacent boundaries to get durations.
    pub end: Span,
}

impl Segment {
    /// Pair a byte range with its exact end time without rounding or validation.
    #[must_use]
    pub const fn new(bytes: Range<u64>, end: Span) -> Self {
        Self { bytes, end }
    }
}
