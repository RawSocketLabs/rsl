//! What the samples of a new stream are.

use alloc::vec::Vec;
use core::ops::{Shl, Shr};

use crate::{ChannelMask, EncodeError};

/// What the samples of a new stream are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Format {
    /// Samples per second of each channel, at most 1,048,575. 0 if they are no sound over time.
    pub rate: u32,

    /// How many channels there are: 1 to 8.
    pub channels: u8,

    /// How many bits each sample has: 4 to 32. Many decoders only know 16 and 24.
    pub bits: u8,

    /// Which speakers the channels are for. `None` if they are [the usual ones](ChannelMask::usual). Any others are
    /// stated in a tag, which the streamable subset does not allow and many decoders ignore.
    pub speakers: Option<ChannelMask>,
}

impl Format {
    /// Sound for the usual speakers.
    #[must_use]
    pub const fn new(rate: u32, channels: u8, bits: u8) -> Self {
        Self {
            rate,
            channels,
            bits,
            speakers: None,
        }
    }

    /// Whether FLAC can state all of it.
    pub(crate) fn check(&self) -> Result<(), EncodeError> {
        let speakers = self
            .speakers
            .map_or(0, |ChannelMask(mask)| mask.count_ones());
        if self.rate >= 1 << 20 {
            Err(EncodeError::Format("rate"))
        } else if !(1..=8).contains(&self.channels) {
            Err(EncodeError::Format("number of channels"))
        } else if !(4..=32).contains(&self.bits) {
            Err(EncodeError::Format("sample size"))
        } else if speakers > u32::from(self.channels) {
            Err(EncodeError::Format("set of speakers"))
        } else {
            Ok(())
        }
    }

    /// The speakers, unless they are those that a decoder takes them for anyway.
    pub(crate) fn unusual_speakers(&self) -> Option<ChannelMask> {
        self.speakers
            .filter(|&mask| Some(mask) != ChannelMask::usual(self.channels))
    }

    /// Goes through the samples of each channel, and gives how many each has.
    ///
    /// `take` gets the number of the channel too.
    pub(crate) fn check_samples<'a>(
        &self,
        channels: impl IntoIterator<Item = &'a [i32]>,
        mut take: impl FnMut(usize, &'a [i32]),
    ) -> Result<usize, EncodeError> {
        let mut channels = channels.into_iter();
        let mut len = None;
        for index in 0..self.channels {
            let samples = channels.next().ok_or(EncodeError::Channels)?;
            if samples.len() != *len.get_or_insert(samples.len()) {
                return Err(EncodeError::Uneven(index));
            }
            let unused = 32 - u32::from(self.bits);
            let fits = |&sample: &i32| sample.shl(unused).shr(unused) == sample;
            if !samples.iter().all(fits) {
                return Err(EncodeError::Range(index));
            }
            take(usize::from(index), samples);
        }
        if channels.next().is_some() {
            return Err(EncodeError::Channels);
        }
        Ok(len.unwrap_or_default())
    }

    /// Appends the bytes that [`StreamInfo::md5`](crate::StreamInfo::md5) is computed of, for samples that are given
    /// as one slice for each channel: the first of each channel, then the second, and so on. Each takes as many whole
    /// bytes as it needs, the lowest first.
    ///
    /// # Errors
    ///
    /// [`EncodeError::Format`] if FLAC can not state the format, and [`EncodeError::Channels`],
    /// [`EncodeError::Uneven`] or [`EncodeError::Range`] if the samples are not what it says. Then `output` is as
    /// before.
    pub fn put_md5_input<'a>(
        &self,
        channels: impl IntoIterator<Item = &'a [i32]>,
        output: &mut Vec<u8>,
    ) -> Result<(), EncodeError> {
        self.check()?;
        let mut all: [&[i32]; 8] = [&[]; 8];
        self.check_samples(channels, |index, samples| all[index] = samples)?;
        interleave(&all[..usize::from(self.channels)], self.bits, output);
        Ok(())
    }
}

/// Appends one sample of each channel after the other. All have the same number of them.
pub(crate) fn interleave(channels: &[&[i32]], bits: u8, output: &mut Vec<u8>) {
    let size = usize::from(bits.div_ceil(8));
    let len = channels.first().map_or(0, |channel| channel.len());
    let start = output.len();
    output.resize(start + len * channels.len() * size, 0);
    if output.len() == start {
        return;
    }
    let step = channels.len() * size;
    for (index, channel) in channels.iter().enumerate() {
        let places = output[start + index * size..].chunks_mut(step);
        for (place, sample) in places.zip(*channel) {
            place[..size].copy_from_slice(&sample.to_le_bytes()[..size]);
        }
    }
}
