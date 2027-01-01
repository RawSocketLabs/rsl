//! What comes before the frames (section 8).

use alloc::format;
use alloc::vec::Vec;
use core::ops::{BitAnd, BitOr, Shl, Shr};

use crate::ErrorKind;

/// The start of a FLAC file, up to its first frame.
///
/// Matroska stores the same for a track. MP4 leaves out [`Setup::MARKER`], so put it in front.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Setup {
    /// What the stream says about all of its frames.
    pub info: StreamInfo,

    /// All other blocks, in order. None of them was read.
    pub blocks: Vec<MetadataBlock>,

    /// How many bytes it takes. The first frame comes next.
    pub size: usize,
}

/// Where a block of metadata is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct MetadataBlock {
    /// What it holds.
    pub kind: BlockKind,

    /// Where its content starts, counted from the `f` of `fLaC`.
    pub at: usize,

    /// The size of its content in bytes, at most 16,777,215.
    pub size: usize,
}

/// What a block of metadata holds (table 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BlockKind {
    /// A [`StreamInfo`].
    StreamInfo,

    /// Nothing. There is room for other blocks to grow.
    Padding,

    /// Data of some program.
    Application,

    /// Where some of the frames are.
    SeekTable,

    /// Tags, such as the title. There can be a [`ChannelMask`] among them.
    Comment,

    /// The tracks of a CD.
    CueSheet,

    /// A picture, such as the cover.
    Picture,

    /// One that the standard has no meaning for, with its number.
    Reserved(u8),
}

/// What a stream says about all of its frames (section 8.2). Nothing makes it true.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct StreamInfo {
    /// The fewest samples per channel that a frame has. The last one can have fewer.
    pub min_block: u16,

    /// The most samples per channel that a frame has. If `min_block` is the same, all frames but the
    /// last have this many.
    pub max_block: u16,

    /// The size in bytes of the smallest frame, if known.
    pub min_frame: Option<u32>,

    /// The size in bytes of the largest frame, if known.
    pub max_frame: Option<u32>,

    /// Samples per second of each channel. 0 if they are no sound over time.
    pub rate: u32,

    /// How many channels there are: 1 to 8.
    pub channels: u8,

    /// How many bits each sample has: 4 to 32.
    pub bits: u8,

    /// How many samples each channel has, if known.
    pub samples: Option<u64>,

    /// The MD5 checksum of all samples, if known. See [`Block::put_md5_input`](crate::Block::put_md5_input).
    pub md5: Option<[u8; 16]>,
}

/// Which speakers the channels are for, where that is not what FLAC says for their number (section
/// 8.6.2).
///
/// Each bit stands for one speaker. The lowest that is set is for the first channel, the next that is
/// set for the second, and so on. Channels beyond those have no speaker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelMask(pub u32);

impl Setup {
    /// What a FLAC file starts with.
    pub const MARKER: [u8; 4] = *b"fLaC";

    /// Reads the setup that `bytes` start with.
    ///
    /// Pictures can make it many megabytes long, and it has no limit. For input that you do not trust,
    /// set one: stop giving it more bytes after that many.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Short`] if it goes on after `bytes`, [`ErrorKind::NoStart`] if this is no FLAC,
    /// and [`ErrorKind::Value`] if the first block is no [`StreamInfo`], or has values in it that
    /// FLAC does not allow.
    pub fn read(bytes: &[u8]) -> Result<Self, ErrorKind> {
        let start = &bytes[..bytes.len().min(Self::MARKER.len())];
        if !Self::MARKER.starts_with(start) {
            return Err(ErrorKind::NoStart);
        }
        let mut at = Self::MARKER.len();
        let mut info = None;
        let mut blocks = Vec::new();
        loop {
            let header = bytes
                .get(at..)
                .and_then(<[u8]>::first_chunk)
                .ok_or(ErrorKind::Short)?;
            let (block, is_last) = MetadataBlock::read(*header, at)?;
            let content = bytes.get(block.at..).unwrap_or_default();
            let content = content.get(..block.size).ok_or(ErrorKind::Short)?;
            match (block.kind, info) {
                (BlockKind::StreamInfo, None) => info = Some(StreamInfo::read(content)?),
                (BlockKind::StreamInfo, Some(_)) | (_, None) => {
                    return Err(ErrorKind::Value("order of the metadata blocks"));
                }
                _ => blocks.push(block),
            }
            at = block.at + block.size;
            if let (true, Some(info)) = (is_last, info) {
                return Ok(Self {
                    info,
                    blocks,
                    size: at,
                });
            }
        }
    }

    /// Makes a setup of this info, and of the speakers if they need a tag.
    pub(crate) fn start(
        info: &StreamInfo,
        speakers: Option<ChannelMask>,
    ) -> Result<Vec<u8>, ErrorKind> {
        let mut bytes = Self::MARKER.to_vec();
        let info = info.write()?;
        MetadataBlock::put(0, &info, speakers.is_none(), &mut bytes);
        if let Some(speakers) = speakers {
            MetadataBlock::put(4, &speakers.comment(), true, &mut bytes);
        }
        Ok(bytes)
    }
}

impl MetadataBlock {
    /// Appends a block of the kind with this number. Its content is short.
    fn put(kind: u8, content: &[u8], is_last: bool, output: &mut Vec<u8>) {
        output.push(kind.bitor(if is_last { 0x80 } else { 0 }));
        let [.., high, middle, low] = content.len().to_be_bytes();
        output.extend([high, middle, low]);
        output.extend(content);
    }

    /// The size in bytes of the header of a block.
    pub const HEADER_SIZE: usize = 4;

    /// Reads the header of a block, which starts at `at`, and says whether it is the last one.
    ///
    /// The first header comes right after [`Setup::MARKER`], and each of the others after the content of
    /// the block before. That is how to go past large pictures without loading them, which
    /// [`Setup::read`] can't.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Value`] if it is of the one kind that no block may ever have.
    pub fn read(
        [first, size @ ..]: [u8; Self::HEADER_SIZE],
        at: usize,
    ) -> Result<(Self, bool), ErrorKind> {
        let kind = match first.bitand(0x7F) {
            0 => BlockKind::StreamInfo,
            1 => BlockKind::Padding,
            2 => BlockKind::Application,
            3 => BlockKind::SeekTable,
            4 => BlockKind::Comment,
            5 => BlockKind::CueSheet,
            6 => BlockKind::Picture,
            0x7F => return Err(ErrorKind::Value("kind of a metadata block")),
            other => BlockKind::Reserved(other),
        };
        let block = Self {
            kind,
            at: at + Self::HEADER_SIZE,
            size: number(&size) as usize,
        };
        Ok((block, first.bitand(0x80) != 0))
    }
}

/// The number in these bytes, of which there are at most four.
fn number(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(0, |sum: u32, &byte| sum.shl(8_u32).bitor(u32::from(byte)))
}

impl StreamInfo {
    /// The fewest samples per channel that any frame but the last can have.
    pub const MIN_BLOCK: u16 = 16;

    /// Where the 34 bytes of it are in a `.flac` file, as nothing but [`Setup::MARKER`] and the header of the block
    /// may come before.
    pub const AT: usize = Setup::MARKER.len() + MetadataBlock::HEADER_SIZE;

    /// Makes the content of a [`BlockKind::StreamInfo`]. A number of samples or a size that there is no room for is
    /// left out, as if it were not known.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Value`] if FLAC does not allow one of the other values.
    pub fn write(&self) -> Result<[u8; 34], ErrorKind> {
        self.check_blocks()?;
        let bits = self.sample_size()?;
        if self.rate >= 1 << 20 {
            return Err(ErrorKind::Value("sample rate of the stream"));
        }
        if !(1..=8).contains(&self.channels) {
            return Err(ErrorKind::Value("channels of the stream"));
        }
        let size = |size: Option<u32>| {
            let size = size.filter(|&size| size < 1 << 24).unwrap_or(0);
            let [_, bytes @ ..] = size.to_be_bytes();
            bytes
        };
        let packed = u64::from(self.rate)
            .shl(3_u32)
            .bitor(u64::from(self.channels - 1))
            .shl(5_u32)
            .bitor(u64::from(bits - 1))
            .shl(36_u32)
            .bitor(self.samples.filter(|&count| count < 1 << 36).unwrap_or(0));

        let mut content = [0; 34];
        content[..2].copy_from_slice(&self.min_block.to_be_bytes());
        content[2..4].copy_from_slice(&self.max_block.to_be_bytes());
        content[4..7].copy_from_slice(&size(self.min_frame));
        content[7..10].copy_from_slice(&size(self.max_frame));
        content[10..18].copy_from_slice(&packed.to_be_bytes());
        content[18..].copy_from_slice(&self.md5.unwrap_or_default());
        Ok(content)
    }

    /// Reads the content of a [`BlockKind::StreamInfo`], of which there are 34 bytes.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Value`] if the size is another, or if it has values that FLAC does not allow.
    pub fn read(content: &[u8]) -> Result<Self, ErrorKind> {
        let Ok(content) = <&[u8; 34]>::try_from(content) else {
            return Err(ErrorKind::Value("size of the stream info"));
        };
        let [m0, m1, x0, x1, rest @ ..] = *content;
        let min_block = u16::from_be_bytes([m0, m1]);
        let max_block = u16::from_be_bytes([x0, x1]);
        let size = |bytes| Some(number(bytes)).filter(|&size| size != 0);
        let [f0, f1, f2, g0, g1, g2, rest @ ..] = rest;

        // 20 bits of rate, 3 of channels, 5 of sample size and 36 of samples.
        let [p0, p1, p2, p3, p4, p5, p6, p7, md5 @ ..] = rest;
        let packed = u64::from_be_bytes([p0, p1, p2, p3, p4, p5, p6, p7]);
        let [_, _, _, _, _, _, _, channels] = packed.shr(41_u32).bitand(7).to_be_bytes();
        let [_, _, _, _, _, _, _, bits] = packed.shr(36_u32).bitand(0x1F).to_be_bytes();
        let info = Self {
            min_block,
            max_block,
            min_frame: size(&[f0, f1, f2]),
            max_frame: size(&[g0, g1, g2]),
            rate: number(&[p0, p1, p2]).shr(4_u32),
            channels: channels + 1,
            bits: bits + 1,
            samples: Some(packed.bitand(0xF_FFFF_FFFF)).filter(|&samples| samples != 0),
            md5: Some(md5).filter(|md5| *md5 != [0; 16]),
        };
        info.check_blocks()?;
        info.sample_size()?;
        Ok(info)
    }

    /// Whether FLAC allows these sizes of blocks.
    fn check_blocks(&self) -> Result<(), ErrorKind> {
        if self.min_block < Self::MIN_BLOCK || self.max_block < self.min_block {
            return Err(ErrorKind::Value("block sizes of the stream"));
        }
        Ok(())
    }

    /// How many bits each sample has, if FLAC allows that many. Callers can change the field.
    pub(crate) fn sample_size(&self) -> Result<u8, ErrorKind> {
        if (4..=32).contains(&self.bits) {
            Ok(self.bits)
        } else {
            Err(ErrorKind::Value("sample size of the stream"))
        }
    }
}

impl ChannelMask {
    /// The name of the tag, in any case.
    const NAME: &[u8] = b"WAVEFORMATEXTENSIBLE_CHANNEL_MASK";

    /// The speakers that this many channels are for if no tag says otherwise (section 9.1.3). `None` unless
    /// it is 1 to 8.
    ///
    /// For 5 and 6 channels, FLAC leaves open whether the last two are for speakers at the sides or behind.
    /// Here they are at the sides, as in ffmpeg.
    #[must_use]
    pub const fn usual(channels: u8) -> Option<Self> {
        Some(Self(match channels {
            1 => 0x4,
            2 => 0x3,
            3 => 0x7,
            4 => 0x33,
            5 => 0x607,
            6 => 0x60F,
            7 => 0x70F,
            8 => 0x63F,
            _ => return None,
        }))
    }

    /// Looks for it in the content of a [`BlockKind::Comment`]. If it is there twice, the first
    /// counts.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Short`] if the comments end too early, [`ErrorKind::Value`] if the tag is there
    /// but is not a number like `0x3`.
    pub fn read(content: &[u8]) -> Result<Option<Self>, ErrorKind> {
        // First the name of the program that made it.
        let (_, rest) = text(content)?;
        let (count, mut rest) = little_endian(rest)?;
        for _ in 0..count {
            let field;
            (field, rest) = text(rest)?;
            let Some((name, value)) = field.split_at_checked(Self::NAME.len()) else {
                continue;
            };
            let Some((b'=', value)) = value.split_first() else {
                continue;
            };
            if name.eq_ignore_ascii_case(Self::NAME) {
                return Self::parse(value)
                    .map(Some)
                    .ok_or(ErrorKind::Value("channel mask"));
            }
        }
        Ok(None)
    }

    /// The content of a [`BlockKind::Comment`] with this as its only tag.
    fn comment(self) -> Vec<u8> {
        let mut tag = Self::NAME.to_vec();
        tag.extend(format!("={:#x}", self.0).bytes());
        let mut content = Vec::new();
        put_text(b"media-flac", &mut content);
        content.extend(1_u32.to_le_bytes());
        put_text(&tag, &mut content);
        content
    }

    fn parse(value: &[u8]) -> Option<Self> {
        let [b'0', b'x' | b'X', digits @ ..] = value else {
            return None;
        };
        // `from_str_radix` would take a sign too.
        if !digits.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let digits = str::from_utf8(digits).ok()?;
        u32::from_str_radix(digits, 16).ok().map(Self)
    }
}

/// A number of four bytes, and what comes after it.
fn little_endian(bytes: &[u8]) -> Result<(u32, &[u8]), ErrorKind> {
    let (number, rest) = bytes.split_first_chunk().ok_or(ErrorKind::Short)?;
    Ok((u32::from_le_bytes(*number), rest))
}

/// Appends a short text with its size before it.
fn put_text(text: &[u8], output: &mut Vec<u8>) {
    let [_, _, _, _, size @ ..] = (text.len() as u64).to_be_bytes();
    output.extend(u32::from_be_bytes(size).to_le_bytes());
    output.extend(text);
}

/// A text with its size before it, and what comes after it.
fn text(bytes: &[u8]) -> Result<(&[u8], &[u8]), ErrorKind> {
    let (size, rest) = little_endian(bytes)?;
    usize::try_from(size)
        .ok()
        .and_then(|size| rest.split_at_checked(size))
        .ok_or(ErrorKind::Short)
}
