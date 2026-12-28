//! What a frame says about itself before its samples (section 9.1).

use core::fmt;
use core::ops::{BitAnd, BitOr, Shl, Shr};

use crate::ErrorKind;
use crate::StreamInfo;
use crate::sum::HeaderSum;

/// What a frame holds, by its own header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FrameHeader {
    /// Where the frame belongs in the stream.
    pub number: Number,

    /// How many samples each channel has: 1 to 65,535.
    pub samples: u16,

    /// Samples per second of each channel. 0 if they are no sound over time.
    pub rate: u32,

    /// How many bits each sample has: 4 to 32.
    pub bits: u8,

    /// How many channels there are: 1 to 8.
    pub channels: u8,

    /// How two channels are stored.
    pub(crate) stereo: Stereo,
}

/// Where a frame belongs in its stream.
///
/// All frames of a stream count the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Number {
    /// How many frames come before it. In such a stream each has the same number of samples, except
    /// for the last.
    Frame(u32),

    /// How many samples of each channel come before it.
    Sample(u64),
}

/// How the two channels of a frame are stored (section 4.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stereo {
    /// Any number of channels, each as it is.
    Plain,

    /// Left, and then left less right.
    LeftSide,

    /// Left less right, and then right.
    SideRight,

    /// The mean of both, and then left less right.
    MidSide,
}

impl Number {
    /// How many samples of each channel come before the frame.
    ///
    /// `None` if it counts frames and `info` does not say that they are all of one size. That is so
    /// in some files with frames of various sizes made before 2007 (appendix B.1).
    #[must_use]
    pub fn position(self, info: &StreamInfo) -> Option<u64> {
        match self {
            Self::Sample(before) => Some(before),
            Self::Frame(0) => Some(0),
            Self::Frame(before) => (info.min_block == info.max_block)
                .then(|| u64::from(before) * u64::from(info.max_block)),
        }
    }
}

impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frame(before) => write!(f, "frame {before}"),
            Self::Sample(before) => write!(f, "frame at sample {before}"),
        }
    }
}

impl Stereo {
    /// Whether this channel is a difference, which takes one bit more.
    pub(crate) const fn is_side(self, channel: usize) -> bool {
        match self {
            Self::Plain => false,
            Self::LeftSide | Self::MidSide => channel == 1,
            Self::SideRight => channel == 0,
        }
    }
}

impl FrameHeader {
    /// The most bytes that a header can take.
    pub const MAX_SIZE: usize = 16;

    /// Reads the header that `bytes` start with, and gives its size too. It takes no more than
    /// [`MAX_SIZE`](Self::MAX_SIZE) of them. Decoding the frame does this by itself.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Short`] if the header goes on after `bytes`. [`ErrorKind::NoInfo`] if only `info` can tell the
    /// rate or size of the samples. [`ErrorKind::HeaderSum`], [`ErrorKind::NoStart`] or [`ErrorKind::Value`] if
    /// it is damaged, or no header.
    pub fn read(bytes: &[u8], info: Option<&StreamInfo>) -> Result<(Self, usize), ErrorKind> {
        let mut input = Input { bytes, at: 0 };
        if input.byte()? != 0xFF {
            return Err(ErrorKind::NoStart);
        }
        let sync = input.byte()?;
        if sync.bitand(0xFE) != 0xF8 {
            return Err(ErrorKind::NoStart);
        }
        let counts_samples = sync.bitand(1) == 1;
        let sizes = input.byte()?;
        let layout = input.byte()?;
        let number = input.number(counts_samples)?;
        let samples = input.samples(sizes.shr(4_u32))?;
        let rate = input.rate(sizes.bitand(0xF))?;
        let (channels, stereo) = match layout.shr(4_u32) {
            plain @ 0..=7 => (plain + 1, Stereo::Plain),
            8 => (2, Stereo::LeftSide),
            9 => (2, Stereo::SideRight),
            10 => (2, Stereo::MidSide),
            _ => return Err(ErrorKind::Value("channels")),
        };
        let bits = match layout.shr(1_u32).bitand(7) {
            0 => None,
            1 => Some(8),
            2 => Some(12),
            4 => Some(16),
            5 => Some(20),
            6 => Some(24),
            7 => Some(32),
            _ => return Err(ErrorKind::Value("sample size")),
        };
        if layout.bitand(1) != 0 {
            return Err(ErrorKind::Value("reserved bit of the frame header"));
        }

        let sum = HeaderSum::of(&bytes[..input.at]);
        if input.byte()? != sum {
            return Err(ErrorKind::HeaderSum);
        }
        let bits = match bits {
            Some(bits) => bits,
            None => info.ok_or(ErrorKind::NoInfo)?.sample_size()?,
        };
        let header = Self {
            number,
            samples,
            rate: rate
                .or(info.map(|info| info.rate))
                .ok_or(ErrorKind::NoInfo)?,
            bits,
            channels,
            stereo,
        };
        Ok((header, input.at))
    }

    /// How many samples all channels have together.
    pub(crate) fn total(&self) -> usize {
        usize::from(self.samples) * usize::from(self.channels)
    }

    /// The most bytes that are looked at for a frame like this.
    pub(crate) fn most_bytes(&self) -> usize {
        // Twice what each sample takes as it is, with one bit more for a difference. Then up to ten bits for a
        // partition of its own. That also has room for a factor of 15 bits with each sample that is stored.
        let sample_bits = 2 * (usize::from(self.bits) + 1) + 10;
        // The headers of the frame and its channels, and the checksums.
        self.total() * sample_bits / 8 + 128
    }
}

/// The bytes of a header, read one by one.
struct Input<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Input<'_> {
    fn byte(&mut self) -> Result<u8, ErrorKind> {
        let byte = *self.bytes.get(self.at).ok_or(ErrorKind::Short)?;
        self.at += 1;
        Ok(byte)
    }

    fn two_bytes(&mut self) -> Result<u16, ErrorKind> {
        Ok(u16::from_be_bytes([self.byte()?, self.byte()?]))
    }

    /// The number of the frame, which is coded like a character in UTF-8, but up to 36 bits long.
    fn number(&mut self, counts_samples: bool) -> Result<Number, ErrorKind> {
        let wrong = ErrorKind::Value("frame number");
        let first = self.byte()?;
        let more = match first.leading_ones() {
            0 => 0,
            ones @ 2..=7 => ones - 1,
            _ => return Err(wrong),
        };
        // The bits of the first byte after the ones and a zero.
        let mut value = u64::from(first.bitand(0x7F_u8.checked_shr(more + 1).unwrap_or(0)));
        if more == 0 {
            value = u64::from(first);
        }
        for _ in 0..more {
            let byte = self.byte()?;
            if byte.bitand(0xC0) != 0x80 {
                return Err(wrong);
            }
            value = value.shl(6_u32).bitor(u64::from(byte.bitand(0x3F)));
        }
        // It has to be stored in as few bytes as it can be. One byte fewer has room for this many bits.
        let shorter_bits = match more {
            0 => 0,
            1 => 7,
            _ => 5 * more + 1,
        };
        if more > 0 && value.shr(shorter_bits) == 0 {
            return Err(wrong);
        }
        if counts_samples {
            Ok(Number::Sample(value))
        } else if more < 6 {
            u32::try_from(value).map(Number::Frame).map_err(|_| wrong)
        } else {
            Err(wrong)
        }
    }

    /// The number of samples, which `code` says or says where to find.
    fn samples(&mut self, code: u8) -> Result<u16, ErrorKind> {
        match code {
            0 => Err(ErrorKind::Value("block size")),
            1 => Ok(192),
            2..=5 => Ok(144_u16.shl(code)),
            6 => Ok(u16::from(self.byte()?) + 1),
            7 => self
                .two_bytes()?
                .checked_add(1)
                .ok_or(ErrorKind::Value("block size")),
            _ => Ok(1_u16.shl(code)),
        }
    }

    /// The sample rate, or `None` if it is that of the stream.
    fn rate(&mut self, code: u8) -> Result<Option<u32>, ErrorKind> {
        let rate = match code {
            0 => return Ok(None),
            1 => 88_200,
            2 => 176_400,
            3 => 192_000,
            4 => 8_000,
            5 => 16_000,
            6 => 22_050,
            7 => 24_000,
            8 => 32_000,
            9 => 44_100,
            10 => 48_000,
            11 => 96_000,
            12 => u32::from(self.byte()?) * 1_000,
            13 => u32::from(self.two_bytes()?),
            14 => u32::from(self.two_bytes()?) * 10,
            _ => return Err(ErrorKind::Value("sample rate")),
        };
        Ok(Some(rate))
    }
}
