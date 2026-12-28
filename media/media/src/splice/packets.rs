//! The packets of a track, wherever they are listed.

use media_isobmff::{Atom, Samples};
use media_types::Packet;

use crate::mp4::Tally;

/// All packets of a track in the order they are decoded.
#[derive(Clone, Debug)]
pub(crate) enum Packets<'a> {
    /// Those that the tables and fragments of an MP4 file list.
    Listed(Vec<&'a Samples>),
}

impl<'a> Packets<'a> {
    pub(super) fn iter(&self) -> impl Iterator<Item = Packet> + use<'a> {
        let Self::Listed(samples) = self;
        samples.clone().into_iter().flat_map(Samples::packets)
    }

    /// When the first is presented and the last one ends.
    pub(super) fn played(&self) -> Option<(i64, i64)> {
        let Self::Listed(samples) = self;
        Tally::of(samples).played
    }

    /// The atoms among the lists that were not read.
    pub(crate) fn other(&self) -> impl Iterator<Item = &'a Atom> + use<'a> {
        let Self::Listed(samples) = self;
        samples
            .clone()
            .into_iter()
            .flat_map(|samples| &samples.other)
    }
}
