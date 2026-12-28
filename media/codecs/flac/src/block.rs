//! The samples of one frame.

use alloc::vec::Vec;

use crate::FrameHeader;
use crate::encoder::format::interleave;

/// The samples of one frame, each channel by itself.
///
/// Use one again and again, and its memory is too.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Block {
    /// What the frame said it is, unless there is none.
    header: Option<FrameHeader>,

    /// All of the first channel, then all of the second, and so on.
    pub(crate) samples: Vec<i32>,
}

impl Block {
    /// One without any samples.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            header: None,
            samples: Vec::new(),
        }
    }

    /// What the frame says about itself. `None` if nothing was decoded, or something damaged.
    #[must_use]
    pub const fn header(&self) -> Option<&FrameHeader> {
        self.header.as_ref()
    }

    /// How many samples each channel has.
    #[must_use]
    pub fn len(&self) -> usize {
        self.header.map_or(0, |header| usize::from(header.samples))
    }

    /// Whether there are no samples.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.header.is_none()
    }

    /// The samples of a channel, counted from 0. Empty if there is no such channel.
    ///
    /// Each is a whole number with as many bits as [`FrameHeader::bits`] says: with 16 it is
    /// -32,768 to 32,767.
    #[must_use]
    pub fn channel(&self, index: usize) -> &[i32] {
        self.channels().nth(index).unwrap_or_default()
    }

    /// The samples of each channel in turn.
    pub fn channels(&self) -> impl ExactSizeIterator<Item = &[i32]> {
        // Without samples there is no channel either, whatever the size.
        self.samples.chunks_exact(self.len().max(1))
    }

    /// Appends the bytes that [`StreamInfo::md5`](crate::StreamInfo::md5) is computed of: the first
    /// sample of each channel, then the second, and so on. Each takes as many whole bytes as it
    /// needs, the lowest first.
    pub fn put_md5_input(&self, output: &mut Vec<u8>) {
        let Some(header) = &self.header else {
            return;
        };
        let mut channels: [&[i32]; 8] = [&[]; 8];
        for (place, channel) in channels.iter_mut().zip(self.channels()) {
            *place = channel;
        }
        interleave(
            &channels[..usize::from(header.channels)],
            header.bits,
            output,
        );
    }

    pub(crate) fn clear(&mut self) {
        self.header = None;
        self.samples.clear();
    }

    /// Makes room for the samples of this frame.
    pub(crate) fn start(&mut self, header: FrameHeader) {
        self.header = Some(header);
        self.samples.resize(header.total(), 0);
    }
}
