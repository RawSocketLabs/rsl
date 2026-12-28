//! What a file says of its samples.

use alloc::vec::Vec;

use media_types::{Pcm, Values};

use crate::format::{EXTENSIBLE, PCM, TAG_GUID};

/// Samples are IEEE 754 numbers (`WAVE_FORMAT_IEEE_FLOAT`).
const FLOAT: u16 = 3;

/// The contents of the `fmt ` chunk, as the file has them.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FormatChunk {
    /// Offset of its first byte, where the code starts.
    pub at: u64,

    /// Which codec it is, or 0xFFFE if [`Extension::guid`] says that. See [`codec`](Self::codec).
    pub tag: u16,

    /// How many channels there are.
    pub channels: u16,

    /// Samples per second of each channel.
    pub rate: u32,

    /// How many bytes a second takes, or about as many if that varies.
    pub byte_rate: u32,

    /// How many bytes belong together: a sample of every channel, or a packet of the codec.
    pub block_align: u16,

    /// How many bits a sample has. The oldest files do not say. Many codecs have 0 here.
    pub bits: Option<u16>,

    /// What the longer header of newer files has besides.
    pub extension: Option<Extension>,

    /// What comes after all of that, such as the setup of the codec. If there is no extension, it starts with its own
    /// size in two bytes.
    pub extra: Vec<u8>,
}

/// What the header that Microsoft calls `WAVEFORMATEXTENSIBLE` has besides, as the file has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Extension {
    /// How many bits of a sample count, from the highest on. See [`FormatChunk::valid_bits`].
    ///
    /// For compressed sound it is how many samples a packet has.
    pub valid_bits: u16,

    /// Which speakers the channels are for, as in [`Format::speakers`](crate::Format::speakers). 0 if that is not said.
    pub speakers: u32,

    /// Which codec it is.
    pub guid: [u8; 16],
}

impl FormatChunk {
    /// The largest there can be, as `extra` states its own size in 16 bits.
    pub(crate) const MOST: u64 = 18 + u16::MAX as u64;

    /// Reads the contents of the chunk at `at`. `None` if there are too few.
    pub(crate) fn read(at: u64, body: &[u8]) -> Option<Self> {
        let mut rest = body;
        let mut chunk = Self {
            at,
            tag: u16::from_le_bytes(take(&mut rest)?),
            channels: u16::from_le_bytes(take(&mut rest)?),
            rate: u32::from_le_bytes(take(&mut rest)?),
            byte_rate: u32::from_le_bytes(take(&mut rest)?),
            block_align: u16::from_le_bytes(take(&mut rest)?),
            bits: take(&mut rest).map(u16::from_le_bytes),
            extension: None,
            extra: Vec::new(),
        };
        if chunk.tag == EXTENSIBLE
            && let Some((extension, after)) = Extension::read(rest)
        {
            chunk.extension = Some(extension);
            rest = after;
        }
        chunk.extra = rest.to_vec();
        Some(chunk)
    }

    /// The number of the codec, whichever of the two headers it is in. 1 is for whole numbers, 3 for others, 6 for A-law
    /// and 7 for μ-law. `None` if the file names it in a way that has no such number.
    #[must_use]
    pub fn codec(&self) -> Option<u16> {
        if self.tag != EXTENSIBLE {
            return Some(self.tag);
        }
        let (tag, rest) = self.extension.as_ref()?.guid.split_first_chunk()?;
        (rest == TAG_GUID).then(|| u16::from_le_bytes(*tag))
    }

    /// How the samples are stored, if they are plain numbers.
    ///
    /// Those with, say, 12 bits are in the highest ones of 16, so this says 16. See [`valid_bits`](Self::valid_bits).
    ///
    /// It is `None` if [`block_align`](Self::block_align) has them take more bytes or fewer, as it is not clear then what
    /// is in those.
    #[must_use]
    pub fn pcm(&self) -> Option<Pcm> {
        let bytes = self.bits.filter(|&bits| bits > 0)?.div_ceil(8);
        let values = match self.codec()? {
            PCM if bytes == 1 => Values::Unsigned,
            PCM => Values::Signed,
            FLOAT => Values::Float,
            _ => return None,
        };
        let align = u32::from(self.channels) * u32::from(bytes);
        let bits = u8::try_from(bytes.checked_mul(8)?).ok()?;
        Pcm::new(values, bits, false).filter(|_| align > 0 && align == u32::from(self.block_align))
    }

    /// How many bits of each number count, from the highest on. The others are zero, unless the file is wrong about that.
    ///
    /// It is `None` if they are not plain numbers, or if the file says something impossible.
    #[must_use]
    pub fn valid_bits(&self) -> Option<u8> {
        let most = self.pcm()?.bits;
        let stated = self.extension.map(|extension| extension.valid_bits);
        // Some programs leave it at 0.
        let bits = stated.filter(|&bits| bits > 0).or(self.bits)?;
        u8::try_from(bits).ok().filter(|&bits| bits <= most)
    }

    /// Which speakers the channels are for, as in [`Format::speakers`](crate::Format::speakers), if the file says that.
    #[must_use]
    pub fn speakers(&self) -> Option<u32> {
        let speakers = self.extension?.speakers;
        Some(speakers).filter(|&speakers| speakers != 0)
    }
}

impl Extension {
    /// Reads what comes after the sample size. The size that it states of itself is passed over, as it is wrong in some
    /// files, while that of the chunk has to be right.
    fn read(mut bytes: &[u8]) -> Option<(Self, &[u8])> {
        let [_, _] = take(&mut bytes)?;
        let extension = Self {
            valid_bits: u16::from_le_bytes(take(&mut bytes)?),
            speakers: u32::from_le_bytes(take(&mut bytes)?),
            guid: take(&mut bytes)?,
        };
        Some((extension, bytes))
    }
}

/// Takes that many bytes off the front, if there are as many.
fn take<const N: usize>(bytes: &mut &[u8]) -> Option<[u8; N]> {
    let (taken, rest) = bytes.split_first_chunk()?;
    *bytes = rest;
    Some(*taken)
}
