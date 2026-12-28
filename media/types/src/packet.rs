//! One coded frame, or a run of uncompressed sound, and where its bytes are.

use core::iter;
use core::ops::Range;

/// Where a packet's stored bytes sit in the source.
///
/// Read through [`Payload::ranges`]: MP4 and Matroska keep a packet in one piece, but MPEG-TS
/// spreads it over many.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Payload(Range<u64>);

impl Payload {
    /// `len` bytes in one piece, starting at `offset`. `None` if they would end past `u64::MAX`.
    #[must_use]
    pub fn contiguous(offset: u64, len: u64) -> Option<Self> {
        Some(Self(offset..offset.checked_add(len)?))
    }

    /// The pieces to read, in order.
    pub fn ranges(&self) -> impl Iterator<Item = Range<u64>> + '_ {
        iter::once(self.0.clone())
    }

    /// Stored size in bytes, before [`Packing::unpack`](crate::Packing::unpack).
    #[must_use]
    pub fn stored_len(&self) -> u64 {
        self.ranges().map(|piece| piece.end - piece.start).sum()
    }
}

/// One coded frame, in decode order.
///
/// Uncompressed sound has no coded frames. MP4 stores each of its audio frames, one value per
/// channel, as a sample of its own, so there a packet is a run of them.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Packet {
    /// Index of the track it belongs to.
    pub track: u32,

    /// Which of the track's codec setups decodes it, counted from 0. MP4 may give a track several;
    /// Matroska gives one, so there it is always 0.
    pub setup: u32,

    /// Presentation time as stored, before any delay or [`Edit`](crate::Edit). A laced Matroska block stores
    /// one time for several frames: each later frame is one [`Track::frame`](crate::Track::frame) after the last, or
    /// `None` if the track declares no frame duration.
    pub pts: Option<i64>,

    /// Decode time. `None` when the container has none, as in Matroska.
    pub dts: Option<i64>,

    /// Duration, when stored for this packet alone. A laced block's duration covers all its
    /// frames, so none of them has one.
    pub duration: Option<u64>,

    /// Whether decoding can start here.
    pub key: bool,

    /// Decoded output to drop from this packet, in ticks. A laced block's padding belongs to its
    /// last frame, or to its first when it is taken off the start.
    pub discard: Discard,

    /// Where the stored bytes sit in the source. Nothing is read until it is needed.
    pub payload: Payload,
}

impl Packet {
    /// A packet of `track` with nothing stored about it but its bytes.
    #[must_use]
    pub const fn new(track: u32, payload: Payload) -> Self {
        Self {
            track,
            setup: 0,
            pts: None,
            dts: None,
            duration: None,
            key: false,
            discard: Discard { start: 0, end: 0 },
            payload,
        }
    }
}

/// Decoded output to drop from the two ends of one packet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Discard {
    /// Ticks to drop from the start.
    pub start: u64,

    /// Ticks to drop from the end.
    pub end: u64,
}
