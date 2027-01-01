//! What containers store once for a whole stream (RFC 7845 section 5.1).

use alloc::vec::Vec;
use core::ops::Shr;

use crate::Error;
use crate::packet::Packets;

/// The header of an Opus stream, which starts with `OpusHead`.
///
/// Ogg and Matroska store it as it is. MP4 leaves out [`Head::MARKER`], says version 0, and puts the high bytes of
/// numbers first.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Head {
    /// How many samples of each channel to drop at the start of the decoded sound. The encoder needed them to get
    /// going.
    pub skip: u16,

    /// Samples per second that the sound had before it was encoded, or 0 if that is not known. It is not the rate to
    /// play at.
    pub input_rate: u32,

    /// How much louder the decoded sound is to be played, in 1/256 of a decibel.
    pub gain: i16,

    family: Family,

    /// How many streams each packet has, and how many of them, all at the start, are of two channels.
    streams: u8,
    pairs: u8,

    /// For each channel to play, which decoded one it is. There are 1 to 255.
    outputs: Vec<u8>,
}

/// What the channels of a stream are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Family {
    /// One channel, or left and right. The stream is stored without any table of channels.
    Stereo,

    /// One to eight speakers around the listener, in the order that Vorbis has them, which is not that of WAV and FLAC
    /// files. With six: front left, center and right, rear left and right, and the one for low frequencies.
    Surround,

    /// This crate can't say what they are for. The number is the one in the header. With 255 nobody can, on purpose,
    /// and others have no meaning in RFC 7845. In RFC 8486, 2 is for ambisonics.
    ///
    /// Later versions may have variants for some of the numbers.
    Unknown(u8),
}

/// Where the sound of a channel comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    /// From one of the streams, counted from 0.
    Stream {
        /// Which stream.
        stream: u8,

        /// Whether it is the right channel of that stream. If not, it is the left or only one.
        is_right: bool,
    },

    /// From none. It is silent.
    Silence,
}

impl Head {
    /// What it starts with.
    pub const MARKER: [u8; 8] = *b"OpusHead";

    /// The number that stands for a channel without sound.
    const SILENT: u8 = 255;

    /// For one channel, with nothing to skip.
    #[must_use]
    pub fn mono() -> Self {
        Self::simple(1)
    }

    /// For left and right, with nothing to skip.
    #[must_use]
    pub fn stereo() -> Self {
        Self::simple(2)
    }

    /// Reads the header that is all of `bytes`.
    ///
    /// # Errors
    ///
    /// [`Error::Short`], [`Error::NoStart`], [`Error::Version`], [`Error::Value`], [`Error::Matrix`], and [`Error::Extra`] unless the
    /// header is of a later version, which can have more in it.
    pub fn read(bytes: &[u8]) -> Result<Self, Error> {
        let marker = &Self::MARKER[..bytes.len().min(Self::MARKER.len())];
        let rest = bytes.strip_prefix(marker).ok_or(Error::NoStart)?;
        let (&[version, channels, fields @ .., family], rest) =
            rest.split_first_chunk::<11>().ok_or(Error::Short)?;
        // Those that differ in the low four bits are compatible.
        if version.shr(4_u32) != 0 {
            return Err(Error::Version(version));
        }
        if family == Family::MATRIX {
            return Err(Error::Matrix);
        }
        let (mut head, rest) = match Family::of(family) {
            Family::Stereo if matches!(channels, 1 | 2) => (Self::simple(channels), rest),
            Family::Surround if channels > 8 => return Err(Error::Value("number of channels")),
            family if family != Family::Stereo && channels > 0 => {
                Self::mapped(family, channels, rest)?
            }
            _ => return Err(Error::Value("number of channels")),
        };
        if version <= 1 && !rest.is_empty() {
            return Err(Error::Extra(rest.len()));
        }
        let [skip_low, skip_high, rate @ .., gain_low, gain_high] = fields;
        head.skip = u16::from_le_bytes([skip_low, skip_high]);
        head.input_rate = u32::from_le_bytes(rate);
        head.gain = i16::from_le_bytes([gain_low, gain_high]);
        Ok(head)
    }

    /// The version 1 identification packet for Ogg or Matroska (RFC 7845
    /// section 5.1). This writes the fields understood by [`Self::read`].
    /// To preserve extensions from a later version, keep the original bytes.
    #[must_use]
    pub fn write(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(21 + self.outputs.len());
        bytes.extend(Self::MARKER);
        bytes.extend([1, self.channels()]);
        bytes.extend(self.skip.to_le_bytes());
        bytes.extend(self.input_rate.to_le_bytes());
        bytes.extend(self.gain.to_le_bytes());
        bytes.push(match self.family {
            Family::Stereo => 0,
            Family::Surround => 1,
            Family::Unknown(value) => value,
        });
        if self.family != Family::Stereo {
            bytes.extend([self.streams, self.pairs]);
            bytes.extend_from_slice(&self.outputs);
        }
        bytes
    }

    /// How many channels are to be played: 1 to 255.
    #[must_use]
    pub fn channels(&self) -> u8 {
        // There can't be more, as the header counts them with eight bits.
        u8::try_from(self.outputs.len()).unwrap_or(u8::MAX)
    }

    /// What they are for.
    #[must_use]
    pub const fn family(&self) -> Family {
        self.family
    }

    /// How many streams of one or two channels each packet of the container has. For [`Family::Stereo`] that is
    /// always one.
    #[must_use]
    pub const fn streams(&self) -> u8 {
        self.streams
    }

    /// How many of the streams are to be decoded to two channels. They come first.
    #[must_use]
    pub const fn pairs(&self) -> u8 {
        self.pairs
    }

    /// Where the sound of each channel comes from. Two channels can have the same source, and some of what was decoded
    /// can be for none.
    pub fn outputs(&self) -> impl ExactSizeIterator<Item = Output> {
        self.outputs.iter().map(|&index| self.output(index))
    }

    /// How many samples of each channel the packet that is all of `bytes` lasts, if it can be decoded. This finds all that
    /// [`Decoder::decode`](crate::Decoder::decode) has an error for, and decodes nothing.
    ///
    /// # Errors
    ///
    /// All that [`crate::Packet::read`] has, for any of the streams, and [`Error::UnequalPackets`].
    pub fn samples_of(&self, bytes: &[u8]) -> Result<u32, Error> {
        Packets::new(bytes, self.streams.into()).samples()
    }

    fn output(&self, index: u8) -> Output {
        if index == Self::SILENT {
            Output::Silence
        } else if index / 2 < self.pairs {
            Output::Stream {
                stream: index / 2,
                is_right: index % 2 == 1,
            }
        } else {
            Output::Stream {
                stream: index - self.pairs,
                is_right: false,
            }
        }
    }

    /// One stream of this many channels, 1 or 2.
    fn simple(channels: u8) -> Self {
        Self {
            skip: 0,
            input_rate: 0,
            gain: 0,
            family: Family::Stereo,
            streams: 1,
            pairs: channels - 1,
            outputs: (0..channels).collect(),
        }
    }

    /// With the table that `bytes` start with (section 5.1.1). Gives what follows it too.
    fn mapped(family: Family, channels: u8, bytes: &[u8]) -> Result<(Self, &[u8]), Error> {
        let (&[streams, pairs], rest) = bytes.split_first_chunk().ok_or(Error::Short)?;
        let (outputs, rest) = rest.split_at_checked(channels.into()).ok_or(Error::Short)?;
        let decoded = streams.checked_add(pairs);
        let decoded = decoded.filter(|_| streams > 0 && pairs <= streams);
        let decoded = decoded.ok_or(Error::Value("number of streams"))?;
        let is_known = |&index: &u8| index < decoded || index == Self::SILENT;
        if !outputs.iter().all(is_known) {
            return Err(Error::Value("source of a channel"));
        }
        let head = Self {
            family,
            streams,
            pairs,
            outputs: outputs.to_vec(),
            ..Self::simple(1)
        };
        Ok((head, rest))
    }
}

impl Family {
    /// The one with a matrix in place of the table (RFC 8486 section 3.2).
    const MATRIX: u8 = 3;

    const fn of(number: u8) -> Self {
        match number {
            0 => Self::Stereo,
            1 => Self::Surround,
            other => Self::Unknown(other),
        }
    }
}
