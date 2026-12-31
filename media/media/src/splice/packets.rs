//! The packets of a track, wherever they are listed.

use media_isobmff::{Atom, Samples};
use media_types::{Packet, Payload};

use crate::hevc::Facts;
use crate::mp4::Tally;

/// All packets of a track in the order they are decoded.
#[derive(Clone, Debug)]
pub(crate) enum Packets<'a> {
    /// Those that the tables and fragments of an MP4 file list.
    Listed {
        /// Tables in decoding order, including all fragments.
        samples: Vec<&'a Samples>,

        /// One per available sample when cutting an inspected HEVC track.
        hevc: &'a [Facts],
    },

    /// Those of the track with this index in another kind of file.
    Made(u32, &'a [Made]),

    /// Those of a track in another kind of file where they may be in several pieces.
    Whole {
        packets: &'a [Packet],

        /// The places of those that stand for others that are missing, from the first on. They have no bytes.
        missing: &'a [usize],
    },
}

/// A packet whose times were worked out, in ticks of its track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Made {
    /// Offset of its first byte.
    pub(crate) at: u64,

    pub(crate) pts: i64,
    pub(crate) dts: i64,

    /// Until the next is decoded.
    pub(crate) duration: u64,

    /// How many bytes it has. An MP4 file has no room for more.
    pub(crate) len: u32,

    pub(crate) key: bool,

    /// Its Matroska block is for decoding only.
    pub(crate) invisible: bool,
}

impl Made {
    fn packet(self, track: u32) -> Option<Packet> {
        let payload = Payload::contiguous(self.at, self.len.into())?;
        let mut packet = Packet::new(track, payload);
        packet.pts = Some(self.pts);
        packet.dts = Some(self.dts);
        packet.duration = Some(self.duration);
        packet.key = self.key;
        Some(packet)
    }
}

impl<'a> Packets<'a> {
    pub(super) fn iter(&self) -> impl Iterator<Item = Packet> + use<'a> {
        let headers = self.hevc();
        self.as_stored()
            .enumerate()
            .map(move |(place, mut packet)| {
                packet.key &= headers.get(place).is_none_or(|facts| !facts.needs_earlier);
                packet
            })
    }

    /// A new stream or a fragment must carry the setup needed to start here.
    pub(crate) fn hevc(&self) -> &'a [Facts] {
        match self {
            Self::Listed { hevc, .. } => hevc,
            _ => &[],
        }
    }

    /// Keep sync flags for a player that can recover setup from earlier
    /// packets in the same file.
    pub(crate) fn as_stored(&self) -> impl Iterator<Item = Packet> + use<'a> {
        let (mut listed, mut track, mut made) = (Vec::new(), 0, &[][..]);
        let mut whole = &[][..];
        match self {
            Self::Listed { samples, .. } => listed.clone_from(samples),
            Self::Made(index, packets) => (track, made) = (*index, *packets),
            Self::Whole { packets, .. } => whole = *packets,
        }
        let listed = listed.into_iter().flat_map(Samples::packets);
        let made = made.iter().filter_map(move |made| made.packet(track));
        listed.chain(made).chain(whole.iter().cloned())
    }

    /// Whether this packet can be selected for display. Invisible blocks can
    /// still serve as references in the full decode order.
    pub(crate) fn is_visible(&self, place: usize) -> bool {
        match self {
            Self::Made(_, frames) => !frames[place].invisible,
            Self::Listed { hevc, .. } => hevc.get(place).is_none_or(|facts| !facts.suppressed),
            Self::Whole { .. } => true,
        }
    }

    /// The places of those that only stand for others that are missing, from the first on.
    pub(super) const fn missing(&self) -> &'a [usize] {
        match self {
            Self::Listed { .. } | Self::Made(..) => &[],
            Self::Whole { missing, .. } => missing,
        }
    }

    /// When the first is presented and the last one ends.
    pub(super) fn played(&self) -> Option<(i64, i64)> {
        match self {
            Self::Listed { samples, .. } => Tally::of(samples).played,
            Self::Made(_, made) => {
                let ends = made
                    .iter()
                    .map(|made| made.pts.saturating_add_unsigned(made.duration));
                let first = made.iter().map(|made| made.pts).min()?;
                Some((first, ends.max()?))
            }
            Self::Whole { packets, .. } => {
                let times = packets.iter().filter_map(|packet| {
                    let end = packet.pts?.saturating_add_unsigned(packet.duration?);
                    Some((packet.pts?, end))
                });
                times.reduce(|(first, last), (start, end)| (first.min(start), last.max(end)))
            }
        }
    }

    /// The atoms among the lists that were not read.
    pub(crate) fn other(&self) -> impl Iterator<Item = &'a Atom> + use<'a> {
        let listed = match self {
            Self::Listed { samples, .. } => samples.clone(),
            Self::Made(..) | Self::Whole { .. } => Vec::new(),
        };
        listed.into_iter().flat_map(|samples| &samples.other)
    }
}
