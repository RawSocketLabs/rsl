//! The samples of one packet.

use alloc::vec::Vec;

/// The samples of one packet, each channel by itself.
///
/// Use one again and again, and its memory is too.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    /// All of the first channel, then all of the second, and so on.
    pub(crate) samples: Vec<f32>,

    /// How many each channel has.
    len: usize,

    /// For [`Block::damaged`].
    pub(crate) damaged: usize,

    /// For [`Block::concealed`].
    pub(crate) concealed: usize,
}

impl Block {
    /// One without any samples.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            samples: Vec::new(),
            len: 0,
            damaged: 0,
            concealed: 0,
        }
    }

    /// How many samples each channel has.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether there are no samples.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// How many samples of each channel are from frames that were damaged. With several
    /// [streams](crate::Head::streams), this is that of the stream with the most.
    ///
    /// They are as close to the right ones as what could be read allows, which can be far off. As frames depend on
    /// those before them, those that follow may be off as well for a while, and are not counted.
    #[must_use]
    pub const fn damaged(&self) -> usize {
        self.damaged
    }

    /// How many samples of each channel are made up, because their frames were empty. With several
    /// [streams](crate::Head::streams), this is that of the stream with the most.
    ///
    /// Encoders leave frames empty while there is little to hear, and programs that pass packets on can do so for those
    /// that got lost. The sound first goes on much like it was. Then it turns into noise, which gets quieter until it is
    /// as loud as the background was.
    #[must_use]
    pub const fn concealed(&self) -> usize {
        self.concealed
    }

    /// The samples of a channel, counted from 0. Empty if there is no such channel.
    ///
    /// The loudest that can be played is from -1 to 1. Some may be a little beyond that, and those of damaged packets
    /// can be millions of times as loud, even if [`Block::damaged`] does not know of it. Limit them before anyone hears
    /// them.
    #[must_use]
    pub fn channel(&self, index: usize) -> &[f32] {
        self.channels().nth(index).unwrap_or_default()
    }

    /// The samples of each channel in turn.
    pub fn channels(&self) -> impl ExactSizeIterator<Item = &[f32]> {
        // Without samples there is no channel either, whatever the size.
        self.samples.chunks_exact(self.len.max(1))
    }

    /// Makes room for this many samples of each channel. They are all 0.
    pub(crate) fn start(&mut self, channels: usize, len: usize) {
        self.len = len;
        self.damaged = 0;
        self.concealed = 0;
        self.samples.clear();
        self.samples.resize(channels * len, 0.0);
    }
}
