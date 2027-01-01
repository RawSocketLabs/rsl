//! Samples of uncompressed sound, from how a container stores them.

use std::num::NonZeroUsize;
use std::ops::{BitXor, Range, Shr};

use media_types::{Pcm, Values};

/// Uncompressed sound whose values are whole numbers of up to 32 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Raw {
    pcm: Pcm,

    channels: u16,

    /// Bytes that a sample of every channel takes.
    align: NonZeroUsize,
}

/// Some of its samples, each a number around 0.
#[derive(Debug, Default)]
pub(crate) struct Decoded {
    /// Those of the first channel, then those of the next, and so on.
    values: Vec<i32>,

    /// How many each channel has.
    len: usize,
}

impl Raw {
    /// `None` if there are no channels, or the values are of another kind.
    pub(crate) fn new(pcm: Pcm, channels: u32) -> Option<Self> {
        let is_whole = pcm.values != Values::Float && pcm.bits <= 32;
        let channels = u16::try_from(channels).ok().filter(|_| is_whole)?;
        let align = NonZeroUsize::new(usize::from(channels) * usize::from(pcm.bytes()))?;
        Some(Self {
            pcm,
            channels,
            align,
        })
    }

    pub(crate) const fn channels(self) -> u16 {
        self.channels
    }

    pub(crate) const fn bits(self) -> u8 {
        self.pcm.bits
    }

    /// Bytes that a sample of every channel takes.
    pub(crate) const fn align(self) -> usize {
        self.align.get()
    }

    /// Reads the samples that `bytes` hold into `output`, in place of what it had.
    pub(crate) fn read(self, bytes: &[u8], output: &mut Decoded) {
        output.len = bytes.len() / self.align;
        output.values.clear();
        output
            .values
            .reserve(output.len * usize::from(self.channels));
        for channel in 0..usize::from(self.channels) {
            match self.pcm.bytes() {
                1 => self.read_channel::<1>(bytes, channel, &mut output.values),
                2 => self.read_channel::<2>(bytes, channel, &mut output.values),
                3 => self.read_channel::<3>(bytes, channel, &mut output.values),
                _ => self.read_channel::<4>(bytes, channel, &mut output.values),
            }
        }
    }

    /// The same for one channel, whose values have `N` bytes.
    fn read_channel<const N: usize>(self, bytes: &[u8], channel: usize, values: &mut Vec<i32>) {
        let frames = bytes.chunks_exact(self.align.get());
        let stored = frames.filter_map(|frame| frame[channel * N..].first_chunk::<N>());
        // The first bit of a number from 0 on says whether it is above the middle, and that of others the opposite.
        let flip = if self.pcm.values == Values::Unsigned {
            i32::MIN
        } else {
            0
        };
        let unused = 32 - u32::from(self.pcm.bits);
        let is_big_endian = self.pcm.big_endian;
        values.extend(stored.map(|&value| {
            let mut value = value;
            if !is_big_endian {
                value.reverse();
            }
            let mut wide = [0; 4];
            wide[..N].copy_from_slice(&value);
            i32::from_be_bytes(wide).bitxor(flip).shr(unused)
        }));
    }
}

impl Decoded {
    /// Has these in place of what it had: `len` of the first channel, then those of the next, and so on.
    pub(crate) fn set(&mut self, len: usize, values: impl Iterator<Item = i32>) {
        self.len = len;
        self.values.clear();
        self.values.extend(values);
    }

    /// How many samples each channel has.
    pub(crate) const fn len(&self) -> usize {
        self.len
    }

    /// These samples of each channel in turn.
    pub(crate) fn channels(&self, taken: Range<usize>) -> impl Iterator<Item = &[i32]> {
        // Without samples there is nothing to ask for.
        let channels = self.values.chunks_exact(self.len.max(1));
        channels.map(move |samples| &samples[taken.clone()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(values: Values, bits: u8, big_endian: bool, channels: u32, bytes: &[u8]) -> Vec<i32> {
        let pcm = Pcm::new(values, bits, big_endian).expect("there are such");
        let raw = Raw::new(pcm, channels).expect("it is whole");
        let mut output = Decoded::default();
        raw.read(bytes, &mut output);
        output.values
    }

    #[test]
    fn the_same_bytes_are_other_numbers_in_each_way() {
        use Values::{Signed, Unsigned};
        let bytes = [
            0x80, 0x00, 0x01, 0x7F, 0xFF, 0xFE, 0x00, 0x01, 0x02, 0x03, 0x04, 0x85,
        ];
        let pairs = |big| read(Signed, 16, big, 1, &bytes[..4]);
        assert_eq!(pairs(true), [-0x8000, 0x017F]);
        assert_eq!(pairs(false), [0x0080, 0x7F01]);
        assert_eq!(
            read(Unsigned, 16, true, 1, &bytes[..4]),
            [0, 0x017F - 0x8000]
        );
        assert_eq!(
            read(Signed, 8, false, 1, &bytes[..5]),
            [-128, 0, 1, 127, -1]
        );
        assert_eq!(
            read(Unsigned, 8, false, 1, &bytes[..5]),
            [0, -128, -127, -1, 127]
        );
        assert_eq!(
            read(Signed, 24, true, 1, &bytes[..6]),
            [-0x7F_FFFF, 0x7F_FFFE]
        );
        assert_eq!(
            read(Signed, 24, false, 1, &bytes[..6]),
            [0x01_0080, -0x01_0081]
        );
        assert_eq!(read(Signed, 32, true, 1, &bytes[8..]), [0x0203_0485]);
        assert_eq!(
            read(Signed, 32, false, 1, &bytes[8..]),
            [i32::from_le_bytes([2, 3, 4, 0x85])]
        );
    }
}
