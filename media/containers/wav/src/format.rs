//! What the samples of a file are.

use alloc::vec::Vec;

use crate::WriteError;

/// Samples are plain numbers (`WAVE_FORMAT_PCM`).
pub(crate) const PCM: u16 = 1;

/// The longer header is used, which says further on what samples are.
pub(crate) const EXTENSIBLE: u16 = 0xFFFE;

/// What the GUID of an old format tag ends with. The tag comes first (`KSDATAFORMAT_SUBTYPE_PCM`).
pub(crate) const TAG_GUID: [u8; 14] = [
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// What the samples of a file are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Format {
    /// Samples per second of each channel. Not 0, and a second has to take less than 4 GiB.
    pub rate: u32,

    /// How many channels there are. At least one, and one sample of each has to take less than 64 KiB together.
    pub channels: u16,

    /// How many bits each sample has: 1 to 32.
    pub bits: u8,

    /// Which speakers the channels are for, if that is known. Channels are in the order of these bits.
    ///
    /// Each bit stands for one speaker, from the lowest: front left, front right, front centre, low
    /// frequencies, back left, back right, left and right of the centre, back centre, side left, side
    /// right, and seven above the listener. Higher bits are written as they are. So 5.1 is `0x3F`, or `0x60F` with the two at the sides. If
    /// there are more channels than bits, the last ones have no speaker. There can not be fewer.
    pub speakers: Option<u32>,
}

impl Format {
    /// Whether a header can state all of it.
    pub(crate) fn check(&self) -> Result<(), WriteError> {
        let speakers = self.speakers.unwrap_or_default().count_ones();
        if self.rate == 0 {
            Err(WriteError::Format("rate"))
        } else if self.channels == 0 || self.block_align().is_none() {
            Err(WriteError::Format("number of channels"))
        } else if !(1..=32).contains(&self.bits) {
            Err(WriteError::Format("sample size"))
        } else if speakers > u32::from(self.channels) {
            Err(WriteError::Format("set of speakers"))
        } else if self.byte_rate().is_none() {
            Err(WriteError::Format("rate with so many channels"))
        } else {
            Ok(())
        }
    }

    /// How many bytes a sample takes.
    pub(crate) fn sample_size(&self) -> u8 {
        self.bits.div_ceil(8)
    }

    /// How many bytes one sample of every channel takes, if a header can state that.
    pub(crate) fn block_align(&self) -> Option<u16> {
        self.channels.checked_mul(u16::from(self.sample_size()))
    }

    /// How many bytes a second takes, if a header can state that.
    fn byte_rate(&self) -> Option<u32> {
        self.rate.checked_mul(u32::from(self.block_align()?))
    }

    /// Whether the header without speakers and exact sample sizes says all there is to say. It is known to
    /// be for mono in the centre, or for left and right.
    fn is_plain(&self) -> bool {
        let usual = match self.channels {
            1 => 0x4,
            2 => 0x3,
            _ => return false,
        };
        matches!(self.bits, 8 | 16) && self.speakers.is_none_or(|speakers| speakers == usual)
    }

    /// The content of the `fmt ` chunk.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let is_plain = self.is_plain();
        let mut output = Vec::with_capacity(40);
        output.extend(if is_plain { PCM } else { EXTENSIBLE }.to_le_bytes());
        output.extend(self.channels.to_le_bytes());
        output.extend(self.rate.to_le_bytes());
        output.extend(self.byte_rate().unwrap_or_default().to_le_bytes());
        output.extend(self.block_align().unwrap_or_default().to_le_bytes());
        output.extend((u16::from(self.sample_size()) * 8).to_le_bytes());
        if !is_plain {
            // How many more bytes there are.
            output.extend(22_u16.to_le_bytes());
            output.extend(u16::from(self.bits).to_le_bytes());
            output.extend(self.speakers.unwrap_or_default().to_le_bytes());
            output.extend(PCM.to_le_bytes());
            output.extend(TAG_GUID);
        }
        output
    }
}
