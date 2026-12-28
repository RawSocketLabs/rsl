//! What holds for a whole track: its clock, its edits and how its frames were packed.

use alloc::borrow::Cow;
use alloc::vec::Vec;

use crate::{Clock, Packet, Span};

/// Facts that hold for a whole track.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Track {
    /// Clock for every tick count on the track and its packets.
    pub clock: Clock,

    /// Size in ticks of the smallest step the container could store in a packet's time. One for
    /// MP4; 1,000,000 for a Matroska file with the usual millisecond timestamps.
    pub grain: u32,

    /// Duration of every frame in ticks, when the container declares one.
    pub frame: Option<u64>,

    /// Decoder start-up output, in ticks: taken off every packet's time, and that much of the
    /// first output is dropped. Matroska's `CodecDelay`; MP4 uses an [`Edit`] instead.
    pub delay: u64,

    /// How much must be decoded and thrown away after a seek before output is correct.
    pub preroll: u64,

    /// What is presented, in order. Empty means the whole track from time zero.
    pub edits: Vec<Edit>,

    /// How packets' stored bytes become codec frames.
    pub packing: Packing,
}

impl Track {
    /// A track with nothing declared but its clock: exact times, no edits and frames stored whole.
    #[must_use]
    pub const fn new(clock: Clock) -> Self {
        Self {
            clock,
            grain: 1,
            frame: None,
            delay: 0,
            preroll: 0,
            edits: Vec::new(),
            packing: Packing::Whole,
        }
    }

    /// Ticks at the start of `packets`, all of them this track's, that decode but are never shown
    /// because every edit begins later. `None` when there are edits and none shows anything.
    ///
    /// A cut that starts between keyframes leaves some. Matroska has no edit list to hide them
    /// with, so a remux has to say what it will do.
    #[must_use]
    pub fn hidden_lead(&self, packets: &[Packet]) -> Option<u64> {
        if self.edits.is_empty() {
            return Some(0);
        }
        let shown = self.edits.iter().filter_map(Edit::start).min()?;
        let first = packets.iter().filter_map(|packet| packet.pts).min();
        let hidden = first.filter(|&first| first < shown);
        Some(hidden.map_or(0, |first| shown.abs_diff(first)))
    }
}

/// One stretch of the presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    /// Nothing is presented for this long.
    Empty(Span),

    /// The track plays at normal speed.
    Play {
        /// Packet time where it starts.
        start: i64,

        /// How long it lasts. `None` runs to the end of the track.
        length: Option<Span>,
    },

    /// One frame stays up.
    Hold {
        /// Packet time of the frame.
        at: i64,

        /// How long it stays.
        length: Span,
    },

    /// The track plays faster, slower or backwards.
    Scaled {
        /// Packet time where it starts.
        start: i64,

        /// How long it lasts as presented. `None` runs to the end of the track.
        length: Option<Span>,

        /// Speed in 65,536ths of normal, as MP4 stores it: 131,072 is twice as fast. Not 0 or
        /// 65,536, which are [`Edit::Hold`] and [`Edit::Play`].
        rate: i32,
    },
}

impl Edit {
    /// Packet time where it starts, or `None` when it presents nothing.
    #[must_use]
    pub const fn start(&self) -> Option<i64> {
        match *self {
            Self::Empty(_) => None,
            Self::Play { start, .. }
            | Self::Hold { at: start, .. }
            | Self::Scaled { start, .. } => Some(start),
        }
    }

    /// How long it lasts as presented, or `None` when it runs to the end of the track.
    #[must_use]
    pub const fn length(&self) -> Option<Span> {
        match *self {
            Self::Empty(length) | Self::Hold { length, .. } => Some(length),
            Self::Play { length, .. } | Self::Scaled { length, .. } => length,
        }
    }

    /// The same edit from another packet time on, if it presents anything.
    #[must_use]
    pub const fn with_start(self, start: i64) -> Self {
        match self {
            Self::Empty(length) => Self::Empty(length),
            Self::Hold { length, .. } => Self::Hold { at: start, length },
            Self::Play { length, .. } => Self::Play { start, length },
            Self::Scaled { length, rate, .. } => Self::Scaled {
                start,
                length,
                rate,
            },
        }
    }

    /// The same edit, lasting this long as presented.
    #[must_use]
    pub const fn with_length(self, length: Span) -> Self {
        match self {
            Self::Empty(_) => Self::Empty(length),
            Self::Hold { at, .. } => Self::Hold { at, length },
            Self::Play { start, .. } => Self::Play {
                start,
                length: Some(length),
            },
            Self::Scaled { start, rate, .. } => Self::Scaled {
                start,
                length: Some(length),
                rate,
            },
        }
    }
}

/// What a container did to codec frames before storing them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packing {
    /// Nothing.
    Whole,

    /// These bytes were removed from the start of every frame.
    Stripped(Vec<u8>),

    /// Every frame is a zlib stream.
    Zlib,

    /// Every frame is encrypted.
    Encrypted,

    /// Something else, or more than one step.
    Unknown,
}

impl Packing {
    /// The codec frame held in one packet's `stored` bytes. `None` if this crate can't
    /// undo the packing. For zlib that is only because it has no inflater yet.
    #[must_use]
    pub fn unpack<'a>(&self, stored: &'a [u8]) -> Option<Cow<'a, [u8]>> {
        match self {
            Self::Whole => Some(Cow::Borrowed(stored)),
            Self::Stripped(prefix) => Some(Cow::Owned([prefix, stored].concat())),
            Self::Zlib | Self::Encrypted | Self::Unknown => None,
        }
    }
}
