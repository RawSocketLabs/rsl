//! One coded frame, or a run of uncompressed sound, and where its bytes are.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ops::Range;
use core::slice;

/// Where a packet's stored bytes sit in the source.
///
/// Read through [`Payload::ranges`]: MP4 and Matroska keep a packet in one piece, but Ogg and MPEG-TS can spread it
/// over many. Two payloads are equal if they are the same bytes of the source in the same order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Payload(Pieces);

/// The pieces of a payload. None touches the next, and only one that is alone can be empty.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pieces {
    /// Nearly every packet is like this, and it takes no memory of its own.
    One(Range<u64>),

    /// At least two.
    Many(Box<[Range<u64>]>),
}

impl Payload {
    /// `len` bytes in one piece, starting at `offset`. `None` if they would end past `u64::MAX`.
    #[must_use]
    pub fn contiguous(offset: u64, len: u64) -> Option<Self> {
        Some(Self(Pieces::One(offset..offset.checked_add(len)?)))
    }

    /// Bytes in these places, in this order. Pieces that touch are joined, and empty ones left out unless there is
    /// nothing else.
    ///
    /// `None` if there are no pieces, one ends before it starts, or all together are longer than `u64::MAX`.
    ///
    /// ```
    /// use media_types::Payload;
    ///
    /// // Ogg puts a header between two parts of a long packet.
    /// let payload = Payload::of_pieces([282..65_307, 65_335..70_000]).unwrap();
    /// assert_eq!(payload.stored_len(), 69_690);
    /// assert_eq!(Payload::of_pieces([0..10, 10..20]), Payload::contiguous(0, 20));
    /// ```
    #[must_use]
    pub fn of_pieces(pieces: impl IntoIterator<Item = Range<u64>>) -> Option<Self> {
        let mut joined: Vec<Range<u64>> = Vec::new();
        let mut len = 0_u64;
        for piece in pieces {
            len = len.checked_add(piece.end.checked_sub(piece.start)?)?;
            match joined.last_mut() {
                Some(last) if last.end == piece.start => last.end = piece.end,
                Some(_) if piece.is_empty() => {}
                Some(last) if last.is_empty() => *last = piece,
                _ => joined.push(piece),
            }
        }
        Some(Self(match &joined[..] {
            [] => return None,
            [only] => Pieces::One(only.clone()),
            _ => Pieces::Many(joined.into()),
        }))
    }

    /// The pieces to read, in order. There is at least one.
    pub fn ranges(&self) -> impl ExactSizeIterator<Item = Range<u64>> + '_ {
        let pieces = match &self.0 {
            Pieces::One(piece) => slice::from_ref(piece),
            Pieces::Many(pieces) => pieces,
        };
        pieces.iter().cloned()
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
