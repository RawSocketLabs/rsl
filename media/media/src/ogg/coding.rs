//! What the first packet of a stream says about it.

use media_flac::{MetadataBlock, Setup as FlacSetup, StreamInfo};
use media_opus::{Error as OpusError, Head};
use media_types::{Clock, Span};

use crate::{Codec, FrameRate, Kind, Picture, Sound};

/// How a stream is coded, with what is needed of its first packet. That is `None` if it is damaged.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Coding {
    Opus(Result<Head, OpusError>),
    Vorbis(Option<Vorbis>),
    Flac(Option<StreamInfo>),
    Speex(Option<Sound>),
    Theora(Option<Pictures>),
    Vp8(Option<Pictures>),

    /// A stream that describes the others.
    Skeleton,

    Other,
}

/// What a Vorbis stream starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Vorbis {
    pub(super) channels: u8,
    rate: u32,

    /// Samples in a short block.
    pub(super) short: u32,

    /// How many samples the longer of its two kinds of blocks has. Half of them overlap with the next one.
    pub(super) block: u32,
}

/// What a stream of pictures starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pictures {
    picture: Picture,

    /// How long each is shown. `None` if the stream doesn't say.
    frame: Option<Span>,
}

impl Coding {
    const OPUS_TAGS: &[u8] = b"OpusTags";
    const VORBIS: &[u8] = b"\x01vorbis";
    const FLAC: &[u8] = b"\x7FFLAC";
    const SPEEX: &[u8] = b"Speex   ";
    const THEORA: &[u8] = b"\x80theora";
    const VP8: &[u8] = b"OVP80\x01";
    const VP8_TAGS: &[u8] = b"OVP80\x02";
    const SKELETON: &[u8] = b"fishead\0";

    /// By the first packet of a stream, or as much of it as there is.
    pub(crate) fn of(first: &[u8]) -> Self {
        if first.starts_with(&Head::MARKER) {
            Self::Opus(Head::read(first))
        } else if first.starts_with(Self::VORBIS) {
            Self::Vorbis(Vorbis::read(first))
        } else if first.starts_with(Self::FLAC) {
            Self::Flac(Self::flac(first))
        } else if first.starts_with(Self::SPEEX) {
            Self::Speex(Self::speex(first))
        } else if first.starts_with(Self::THEORA) {
            Self::Theora(Pictures::of_theora(first))
        } else if first.starts_with(Self::VP8) {
            Self::Vp8(Pictures::of_vp8(first))
        } else if first.starts_with(Self::SKELETON) {
            Self::Skeleton
        } else {
            Self::Other
        }
    }

    /// The stream info in a first packet of FLAC (RFC 9639, section 10.1).
    fn flac(first: &[u8]) -> Option<StreamInfo> {
        // After the name come the version of this mapping and the number of the other headers.
        let file = first.get(Self::FLAC.len() + 4..)?;
        let block = file.strip_prefix(&FlacSetup::MARKER)?;
        StreamInfo::read(block.get(MetadataBlock::HEADER_SIZE..)?).ok()
    }

    /// After its name a header of Speex has 20 bytes of text with its version, and then numbers of 32 bits.
    fn speex(first: &[u8]) -> Option<Sound> {
        let number = |index: usize| {
            let start = Self::SPEEX.len() + 20 + 4 * index;
            let number = first.get(start..)?.first_chunk()?;
            Some(u32::from_le_bytes(*number))
        };
        let (rate, channels) = (number(2)?, number(5)?);
        let is_valid = rate > 0 && matches!(channels, 1 | 2);
        is_valid.then(|| Sound {
            rate: Some(rate.into()),
            channels,
            bits: None,
        })
    }

    pub(crate) const fn codec(&self) -> Codec {
        match self {
            Self::Opus(_) => Codec::Opus,
            Self::Vorbis(_) => Codec::Vorbis,
            Self::Flac(_) => Codec::Flac,
            Self::Speex(_) => Codec::Speex,
            Self::Theora(_) => Codec::Theora,
            Self::Vp8(_) => Codec::Vp8,
            Self::Skeleton | Self::Other => Codec::Other,
        }
    }

    pub(crate) const fn kind(&self) -> Kind {
        match self {
            Self::Opus(_) | Self::Vorbis(_) | Self::Flac(_) | Self::Speex(_) => Kind::Audio,
            Self::Theora(_) | Self::Vp8(_) => Kind::Video,
            Self::Skeleton | Self::Other => Kind::Other,
        }
    }

    /// What it is called in the type of an Ogg file, as in `audio/ogg; codecs=opus` (RFC 5334, section 4, and RFC
    /// 7845, section 9).
    pub(crate) const fn codec_string(&self) -> Option<&'static str> {
        Some(match self {
            Self::Opus(_) => "opus",
            Self::Vorbis(_) => "vorbis",
            Self::Flac(_) => "flac",
            Self::Speex(_) => "speex",
            Self::Theora(_) => "theora",
            Self::Vp8(_) => "vp8",
            Self::Skeleton | Self::Other => return None,
        })
    }

    pub(crate) fn sound(&self) -> Option<Sound> {
        let (rate, channels, bits) = match self {
            Self::Opus(head) => (48_000, head.as_ref().ok()?.channels(), None),
            Self::Vorbis(head) => head.map(|head| (head.rate, head.channels, None))?,
            Self::Flac(info) => {
                info.map(|info| (info.rate, info.channels, Some(info.bits.into())))?
            }
            Self::Speex(sound) => return *sound,
            Self::Theora(_) | Self::Vp8(_) | Self::Skeleton | Self::Other => return None,
        };
        Some(Sound {
            rate: (rate > 0).then(|| rate.into()),
            channels: channels.into(),
            bits,
        })
    }

    const fn pictures(&self) -> Option<Pictures> {
        match self {
            Self::Theora(pictures) | Self::Vp8(pictures) => *pictures,
            _ => None,
        }
    }

    pub(crate) fn picture(&self) -> Option<Picture> {
        self.pictures().map(|pictures| pictures.picture)
    }

    pub(crate) fn frame_rate(&self) -> Option<FrameRate> {
        self.pictures()?.frame.map(FrameRate::Declared)
    }

    /// What its positions count. `None` if this crate can't tell when anything plays by them.
    pub(crate) fn clock(&self) -> Option<Clock> {
        let rate = match self {
            Self::Opus(Ok(_)) => 48_000,
            Self::Vorbis(Some(head)) => head.rate,
            Self::Flac(Some(info)) => info.rate,
            _ => return None,
        };
        (rate > 0).then(|| Clock::per_second(rate))
    }

    /// How many ticks after its first packet starts are not to be played.
    pub(crate) fn skip(&self) -> u16 {
        match self {
            Self::Opus(Ok(head)) => head.skip,
            _ => 0,
        }
    }

    /// Whether it is damaged, and not just of a kind that is not known here.
    pub(crate) const fn is_damaged(&self) -> bool {
        match self {
            Self::Opus(head) => {
                !matches!(head, Ok(_) | Err(OpusError::Matrix | OpusError::Version(_)))
            }
            Self::Vorbis(head) => head.is_none(),
            Self::Flac(info) => info.is_none(),
            Self::Speex(sound) => sound.is_none(),
            Self::Theora(pictures) | Self::Vp8(pictures) => pictures.is_none(),
            Self::Skeleton | Self::Other => false,
        }
    }

    /// Whether a packet that comes after the first `count` ones and starts with `start` is one more header, and not sound or
    /// a picture.
    pub(crate) fn is_header(&self, count: u64, start: &[u8]) -> bool {
        let first = start.first().copied();
        match self {
            Self::Opus(_) => start.starts_with(Self::OPUS_TAGS),
            // Those of the sound have an even number there.
            Self::Vorbis(_) => first.is_some_and(|first| first % 2 == 1),
            // Those of the pictures start with a bit that is not set.
            Self::Theora(_) => first.is_some_and(|first| first >= 0x80),
            // All frames start with this byte, and no block of metadata does.
            Self::Flac(_) => first.is_some_and(|first| first != 0xFF),
            // Nothing in it tells.
            Self::Speex(_) => count == 1,
            Self::Vp8(_) => start.starts_with(Self::VP8_TAGS),
            Self::Skeleton | Self::Other => false,
        }
    }

    /// What to call such a header, unless it only has what a decoder needs, or fills space.
    pub(crate) fn name_of(&self, start: &[u8]) -> Option<&'static str> {
        let first = start.first().copied()?;
        match self {
            Self::Opus(_) => Some("OpusTags"),
            Self::Vorbis(_) => (first == 0x03).then_some("Vorbis comment"),
            Self::Theora(_) => (first == 0x81).then_some("Vorbis comment"),
            // The highest bit is set for the last block.
            Self::Flac(_) => match first % 0x80 {
                1 | 3 => None,
                4 => Some("Vorbis comment"),
                6 => Some("Picture"),
                _ => Some("metadata block"),
            },
            Self::Speex(_) | Self::Vp8(_) => Some("Vorbis comment"),
            Self::Skeleton | Self::Other => None,
        }
    }

    /// The most ticks that `packets` last with which a stream starts. `None` if that is not known.
    pub(crate) fn most_ticks(&self, packets: u64) -> Option<u64> {
        match self {
            // Only two blocks together make sound: a quarter of each.
            Self::Vorbis(Some(head)) => Some(
                packets
                    .saturating_sub(1)
                    .saturating_mul(u64::from(head.block / 2)),
            ),
            Self::Flac(Some(info)) => Some(packets.saturating_mul(info.max_block.into())),
            _ => None,
        }
    }
}

impl Vorbis {
    /// From a stream's first packet.
    fn read(first: &[u8]) -> Option<Self> {
        let (&[version @ .., channels, r0, r1, r2, r3], rest) = first
            .strip_prefix(Coding::VORBIS)?
            .split_first_chunk::<9>()?;
        // Three bit rates, and two powers of two in four bits each, the smaller one first.
        let &[blocks, framing] = rest.get(12..14)? else {
            return None;
        };
        let (short, long) = (blocks % 16, blocks / 16);
        let head = Self {
            channels,
            rate: u32::from_le_bytes([r0, r1, r2, r3]),
            short: 1 << short,
            block: 1 << long,
        };
        let is_valid = version == [0; 4]
            && channels > 0
            && head.rate > 0
            && (6..=13).contains(&short)
            && (short..=13).contains(&long)
            && framing & 1 == 1;
        is_valid.then_some(head)
    }
}

impl Pictures {
    /// From the first packet of a Theora stream.
    fn of_theora(first: &[u8]) -> Option<Self> {
        // The version, and the size in blocks of 16 pixels. The size to show follows.
        let fields = first.strip_prefix(Coding::THEORA)?.get(7..)?;
        let &[w0, w1, w2, h0, h1, h2, _x, _y, ref rate @ ..] = fields.first_chunk::<16>()?;
        let width = u32::from_be_bytes([0, w0, w1, w2]);
        let height = u32::from_be_bytes([0, h0, h1, h2]);
        Self::new(width, height, rate)
    }

    /// From the first packet of a VP8 stream. There is no standard for it, but `FFmpeg` writes it like this.
    fn of_vp8(first: &[u8]) -> Option<Self> {
        // The version.
        let fields = first.strip_prefix(Coding::VP8)?.get(2..)?;
        // The size, and how wide a pixel is.
        let &[w0, w1, h0, h1, _, _, _, _, _, _, ref rate @ ..] = fields.first_chunk::<18>()?;
        let width = u16::from_be_bytes([w0, w1]);
        let height = u16::from_be_bytes([h0, h1]);
        Self::new(width.into(), height.into(), rate)
    }

    /// The rate is a fraction of two numbers.
    fn new(width: u32, height: u32, rate: &[u8]) -> Option<Self> {
        let (frames, seconds) = rate.split_first_chunk()?;
        let frames = u32::from_be_bytes(*frames);
        let seconds = u32::from_be_bytes(*seconds.first_chunk()?);
        let is_known = frames > 0 && seconds > 0;
        let frame = is_known.then(|| Span::new(seconds.into(), Clock::per_second(frames)));
        (width > 0 && height > 0).then_some(Self {
            picture: Picture {
                width,
                height,
                alpha_mode: None,
            },
            frame,
        })
    }
}
