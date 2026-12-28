//! Packets that are stored in several pieces.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io;

use media_types::Payload;

use crate::input::Input;

/// Where the bytes of those packets of a track are that are not in one piece, by the offset of their first byte and their
/// size. That is all there is to say about the others, which are nearly all.
#[derive(Clone, Debug, Default)]
pub(crate) struct Pieces(BTreeMap<(u64, u32), Payload>);

impl Pieces {
    /// Keeps where a packet is, if that takes more than its offset and size. Gives those two. `None` if it is too large
    /// for that.
    pub(crate) fn add(&mut self, packet: Payload) -> Option<(u64, u32)> {
        let mut ranges = packet.ranges();
        let at = ranges.next()?.start;
        let is_split = ranges.next().is_some();
        drop(ranges);
        let place = (at, u32::try_from(packet.stored_len()).ok()?);
        if is_split {
            self.0.insert(place, packet);
        }
        Some(place)
    }

    /// The first `most` bytes of the packet with this offset and size, or all of it if it has fewer.
    pub(crate) fn read<'a>(
        &self,
        (at, len): (u64, u32),
        most: usize,
        file: &'a mut Input<'_>,
    ) -> io::Result<Cow<'a, [u8]>> {
        let most = most as u64;
        Ok(match self.0.get(&(at, len)) {
            Some(packet) => Cow::Owned(file.start_of(packet, most)?),
            None => Cow::Borrowed(file.get(at..at.saturating_add(most.min(len.into())))?),
        })
    }
}
