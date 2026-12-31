//! One full-band CELT frame per packet (RFC 6716 sections 3.1, 3.2.2 and 5.3).

use alloc::vec::Vec;
use core::fmt;

use super::filter::KEPT;
use super::{
    Allocation, BANDS, BIT, Coefficients, Levels, MOST_CHANNELS, MOST_SAMPLES, OVERLAP, Shape,
    Wishes, bands, mdct,
};
use crate::range::RangeEncoder;
use crate::{Head, RATE};

/// Encode mono or stereo at 48 kHz into fixed-size Opus packets of 20 ms each.
///
/// Provide one slice per channel, left first. Keep the header returned by
/// [`Self::head`] with the packets. At playback skip its [`Head::skip`]
/// samples and trim the padding returned by [`Self::finish`] at the end.
/// The skip and the padding count samples per channel.
///
/// ```
/// use media_opus::Encoder;
///
/// let mut encoder = Encoder::mono().bitrate(48_000)?;
/// let bytes = encoder.packet_bytes();
/// let head = encoder.head();
/// let mut output = Vec::new();
/// encoder.encode([&[0.0; 960][..]], &mut output)?;
/// let padding = encoder.finish([&[0.0; 900][..]], &mut output)?;
/// assert_eq!(output.len(), 3 * bytes);
/// assert_eq!(3 * 960 - head.skip - padding, 1860);
/// # Ok::<(), media_opus::EncodeError>(())
/// ```
#[derive(Clone, Debug)]
pub struct Encoder {
    /// One for mono, two for stereo.
    channels: u8,

    /// Bytes per packet, including the table of contents.
    bytes: usize,

    /// State of each channel at the end of the previous packet.
    history: [History; MOST_CHANNELS],

    /// Size of the arithmetic coding interval after the most recent packet.
    range: u32,
}

/// Input shared by consecutive transforms.
#[derive(Clone, Copy, Debug)]
struct History {
    /// Last input multiplied by 32768, before pre-emphasis.
    previous: f32,

    /// Last 2.5 ms, after pre-emphasis.
    tail: [f32; OVERLAP],
}

/// Why an encoder could not be configured or a block could not be encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncodeError {
    /// Outside the range of [`Encoder::bitrate`] or a fraction of a byte per packet.
    Bitrate,

    /// A channel is missing or there are too many.
    Channels,

    /// Wrong number of samples or channels of different lengths.
    Length,

    /// A sample is outside -1 to 1 or is not finite.
    Sample,

    /// The caller's output buffer cannot grow to hold a packet.
    NoSpace,

    /// The frame did not fit in the selected packet size.
    Budget,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bitrate => "unsupported Opus bitrate",
            Self::Channels => "wrong number of Opus input channels",
            Self::Length => "wrong number of samples in an Opus block",
            Self::Sample => "Opus samples must be finite and between -1 and 1",
            Self::NoSpace => "the output buffer cannot hold another Opus packet",
            Self::Budget => "the Opus frame did not fit in the packet",
        })
    }
}

impl core::error::Error for EncodeError {}

impl Encoder {
    /// One channel at 64 kbit/s.
    #[must_use]
    pub const fn mono() -> Self {
        Self::new(1, 160)
    }

    /// Left and right at 128 kbit/s in total.
    #[must_use]
    pub const fn stereo() -> Self {
        Self::new(2, 320)
    }

    const fn new(channels: u8, bytes: usize) -> Self {
        Self {
            channels,
            bytes,
            history: [History {
                previous: 0.0,
                tail: [0.0; OVERLAP],
            }; MOST_CHANNELS],
            range: 0,
        }
    }

    /// Set the total bits per second including the Opus packet headers.
    ///
    /// # Errors
    ///
    /// [`EncodeError::Bitrate`] unless the rate is a multiple of 400 (one
    /// byte per 20 ms), at least 24,000 per channel and at most 510,000 in total.
    pub fn bitrate(mut self, bits: u32) -> Result<Self, EncodeError> {
        if !bits.is_multiple_of(400)
            || !(24_000 * u32::from(self.channels)..=510_000).contains(&bits)
        {
            return Err(EncodeError::Bitrate);
        }
        self.bytes = (bits / 400) as usize;
        Ok(self)
    }

    /// Header for the container, including the 2.5 ms transform delay.
    #[must_use]
    pub fn head(&self) -> Head {
        let mut head = if self.channels == 1 {
            Head::mono()
        } else {
            Head::stereo()
        };
        head.input_rate = RATE;
        head.skip = super::DELAY;
        head
    }

    /// Samples per channel in a complete block.
    #[must_use]
    pub const fn block_size(&self) -> usize {
        MOST_SAMPLES
    }

    /// Bytes appended by each call to [`Self::encode`].
    #[must_use]
    pub const fn packet_bytes(&self) -> usize {
        self.bytes
    }

    /// Compare with [`crate::Decoder::final_range`] to check synchronization.
    /// Matching ranges do not guarantee matching samples. Raw bits, for
    /// example, leave the range unchanged. Zero before the first packet.
    #[must_use]
    pub const fn final_range(&self) -> u32 {
        self.range
    }

    /// Append one packet. Supply 960 samples from -1 to 1 per channel.
    ///
    /// # Errors
    ///
    /// Wrong channel count, length or sample value, or the packet does not
    /// fit in the requested bitrate or output buffer. On error both the
    /// encoder and the output are unchanged.
    pub fn encode<'a>(
        &mut self,
        channels: impl IntoIterator<Item = &'a [f32]>,
        output: &mut Vec<u8>,
    ) -> Result<(), EncodeError> {
        let input = self.input(channels, true)?;
        self.append(input, output)
    }

    /// Append the last one or two packets and return the number of decoded
    /// samples per channel to trim at the end. Supply 0 to 959 samples per
    /// channel, even for a stream ending exactly on a packet boundary.
    ///
    /// The last 120 samples of input need the next transform. With more than
    /// 840 samples left that means a second packet. For Ogg, subtract the
    /// returned padding from the total decoded sample count to get the last
    /// granule position (RFC 7845 section 4.4).
    ///
    /// # Errors
    ///
    /// As for [`Self::encode`]. On error the output is unchanged.
    pub fn finish<'a>(
        mut self,
        channels: impl IntoIterator<Item = &'a [f32]>,
        output: &mut Vec<u8>,
    ) -> Result<u16, EncodeError> {
        let input = self.input(channels, false)?;
        let needed = input[0].len() + OVERLAP;
        let padding = u16::try_from(needed.next_multiple_of(MOST_SAMPLES) - needed)
            .map_err(|_| EncodeError::Length)?;
        let before = output.len();
        self.append(input, output)?;
        if needed > MOST_SAMPLES
            && let Err(error) = self.append([&[]; MOST_CHANNELS], output)
        {
            output.truncate(before);
            return Err(error);
        }
        Ok(padding)
    }

    fn input<'a>(
        &self,
        channels: impl IntoIterator<Item = &'a [f32]>,
        whole: bool,
    ) -> Result<[&'a [f32]; MOST_CHANNELS], EncodeError> {
        let mut input = [&[][..]; MOST_CHANNELS];
        let mut channels = channels.into_iter();
        let used = &mut input[..self.channels.into()];
        for channel in &mut *used {
            *channel = channels.next().ok_or(EncodeError::Channels)?;
        }
        if channels.next().is_some() {
            return Err(EncodeError::Channels);
        }
        let n = used[0].len();
        if n > MOST_SAMPLES || (n == MOST_SAMPLES) != whole || used.iter().any(|s| s.len() != n) {
            return Err(EncodeError::Length);
        }
        if used
            .iter()
            .flat_map(|s| s.iter())
            .any(|x| !(-1.0..=1.0).contains(x))
        {
            return Err(EncodeError::Sample);
        }
        Ok(input)
    }

    fn append(
        &mut self,
        input: [&[f32]; MOST_CHANNELS],
        output: &mut Vec<u8>,
    ) -> Result<(), EncodeError> {
        let before = output.len();
        output
            .try_reserve(self.bytes)
            .map_err(|_| EncodeError::NoSpace)?;
        output.resize(before + self.bytes, 0);
        let mut history = self.history;
        let shape = Shape {
            size: 3,
            channels: self.channels,
            bands: 0..BANDS,
        };
        let mut filtered = [[0.0; MOST_SAMPLES + OVERLAP]; MOST_CHANNELS];
        let channels = usize::from(self.channels);
        for ch in 0..channels {
            history[ch].filter(input[ch], &mut filtered[ch]);
        }
        let filtered = &filtered[..channels];
        let silent = filtered.iter().flatten().all(|&x| x == 0.0);

        // Configuration 31, one frame, code 0.
        output[before] = if self.channels == 1 { 0xF8 } else { 0xFC };
        let mut range = RangeEncoder::new(&mut output[before + 1..]);
        range.bit(silent, 15);
        if !silent {
            let short = transient(filtered);
            let mut coefficients = [[0.0; MOST_SAMPLES]; MOST_CHANNELS];
            for (sound, values) in filtered.iter().zip(&mut coefficients) {
                if short {
                    short_blocks(sound, values);
                } else {
                    mdct::forward(sound, values);
                }
            }
            write(&mut range, &shape, &mut coefficients, short);
        }
        let Some(state) = range.finish() else {
            output.truncate(before);
            return Err(EncodeError::Budget);
        };
        self.history = history;
        self.range = state;
        Ok(())
    }
}

impl History {
    /// Filter the zero padding too, so the last sample contributes even
    /// when it is right at the packet boundary.
    fn filter(&mut self, samples: &[f32], input: &mut [f32]) {
        input[..OVERLAP].copy_from_slice(&self.tail);
        for (i, value) in input[OVERLAP..].iter_mut().enumerate() {
            let next = samples.get(i).copied().unwrap_or(0.0) * 32768.0;
            *value = next - KEPT * self.previous;
            self.previous = next;
        }
        self.tail.copy_from_slice(&input[MOST_SAMPLES..]);
    }
}

/// Use short transforms when a quarter of one channel's energy falls
/// within 0.625 ms. The channels share a block size, so ignore attacks
/// more than 30 dB below the stronger channel.
fn transient(input: &[[f32; MOST_SAMPLES + OVERLAP]]) -> bool {
    let mut loudest = 0.0_f32;
    let mut attack = 0.0_f32;
    for lane in input {
        let mut total = 0.0;
        let mut peak = 0.0_f32;
        for part in lane.as_chunks::<{ OVERLAP / 4 }>().0 {
            let energy = part.iter().map(|x| x * x).sum::<f32>();
            total += energy;
            peak = peak.max(energy);
        }
        loudest = loudest.max(total);
        if 4.0 * peak > total {
            attack = attack.max(total);
        }
    }
    attack > 0.0 && attack * 1000.0 >= loudest
}

/// The eight transforms are consecutive in time. Within each band,
/// put their coefficients together in the order required for coding.
fn short_blocks(input: &[f32], values: &mut [f32]) {
    let mut block = [0.0; OVERLAP];
    for i in 0..8 {
        mdct::forward(&input[i * OVERLAP..][..2 * OVERLAP], &mut block);
        for pair in super::EDGES.windows(2) {
            let start = usize::from(pair[0]);
            let width = usize::from(pair[1]) - start;
            values[8 * start + i * width..][..width].copy_from_slice(&block[start..][..width]);
        }
    }
}

/// Independent levels, no postfilter and no spreading. Give the loudest
/// bands extra precision.
fn write(range: &mut RangeEncoder, shape: &Shape, coefficients: &mut Coefficients, short: bool) {
    range.bit(false, 1);
    range.bit(short, 3);
    range.bit(true, 3);
    let target = Levels::measure(shape, coefficients);
    let mut levels = Levels::USUAL;
    levels.write(range, shape, &target, true);

    // Select zero joins or splits in every band (section 4.3.4.5).
    // For short blocks this is the first choice with all bands changed.
    range.bit(short, if short { 2 } else { 4 });
    for _ in 1..BANDS {
        range.bit(false, if short { 4 } else { 5 });
    }
    if short {
        range.bit(false, 1);
    }
    range.symbol(0, &[25, 23, 2, 0], 5);
    let wishes = Wishes::write(range, shape, &target, short);
    let bits = range.len() * BIT - range.used_eighths() - 1 - i32::from(short) * BIT;
    let allocation = Allocation::new(range, shape, &wishes, bits);
    levels.write_fine(range, shape, &allocation.precision, &target);
    bands::write(range, shape, &allocation, coefficients, short);
    if short {
        // Preserve the silence between impulses.
        range.raw(0, 1);
    }
    levels.write_last(range, shape, &allocation.precision, &target);
}
