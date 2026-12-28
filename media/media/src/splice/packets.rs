//! The packets of a track, wherever they are listed.

use media_isobmff::{Atom, Samples};
use media_types::{Packet, Payload};

use crate::mp4::Tally;

/// All packets of a track in the order they are decoded.
#[derive(Clone, Debug)]
pub(crate) enum Packets<'a> {
    /// Those that the tables and fragments of an MP4 file list.
    Listed(Vec<&'a Samples>),

    /// Those of the track with this index in another kind of file.
    Made(u32, &'a [Made]),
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
        let (listed, track, made) = match self {
            Self::Listed(samples) => (samples.clone(), 0, &[][..]),
            Self::Made(track, made) => (Vec::new(), *track, *made),
        };
        let listed = listed.into_iter().flat_map(Samples::packets);
        listed.chain(made.iter().filter_map(move |made| made.packet(track)))
    }

    /// When the first is presented and the last one ends.
    pub(super) fn played(&self) -> Option<(i64, i64)> {
        match self {
            Self::Listed(samples) => Tally::of(samples).played,
            Self::Made(_, made) => {
                let ends = made
                    .iter()
                    .map(|made| made.pts.saturating_add_unsigned(made.duration));
                let first = made.iter().map(|made| made.pts).min()?;
                Some((first, ends.max()?))
            }
        }
    }

    /// The atoms among the lists that were not read.
    pub(crate) fn other(&self) -> impl Iterator<Item = &'a Atom> + use<'a> {
        let listed = match self {
            Self::Listed(samples) => samples.clone(),
            Self::Made(..) => Vec::new(),
        };
        listed.into_iter().flat_map(|samples| &samples.other)
    }
}
