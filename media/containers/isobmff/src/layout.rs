//! The fixed layouts at the start of some atoms.
//!
//! Clause numbers are not given: ISO/IEC 14496-12 is not free to read. Apple's `QuickTime` File
//! Format has `mvhd`, `tkhd`, `mdhd`, `hdlr` and sound and picture entries, and Microsoft's
//! MS-SSTR has `tfhd` and `trun`. ETSI TS 126 244 clause 13.5 has `tfdt`. The 64-bit forms of the
//! others and `trex` are held to what ffmpeg writes and reads.

use bnb::{BitAmount, bin};

/// A time or a length of time: 32 bits in version 0 of an atom and 64 in version 1.
#[bin(big, read_only, ctx(version: u8), tag = version)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum Word {
    #[bin(tag = 0)]
    Short { ticks: u32 },

    #[bin(tag = 1)]
    Long { ticks: u64 },
}

impl Word {
    pub(crate) fn ticks(self) -> u64 {
        match self {
            Self::Short { ticks } => ticks.into(),
            Self::Long { ticks } => ticks,
        }
    }

    /// The length it gives, unless all its bits are set to say that nobody knows.
    pub(crate) fn known(self) -> Option<u64> {
        match self {
            Self::Short { ticks: u32::MAX } | Self::Long { ticks: u64::MAX } => None,
            word => Some(word.ticks()),
        }
    }
}

/// `mvhd`.
#[bin(big, read_only)]
#[derive(Debug)]
pub(crate) struct MovieHeader {
    #[br(temp)]
    version: u8,

    #[br(temp, pad_before = 3u32.bytes(), ctx { version })]
    _created: Word,

    #[br(temp, ctx { version })]
    _modified: Word,

    pub(crate) timescale: u32,

    #[br(ctx { version })]
    pub(crate) duration: Word,

    /// After the preferred speed and volume, and bytes that are kept for later use.
    #[br(pad_before = 16u32.bytes())]
    pub(crate) matrix: [u8; 36],
}

/// `tkhd`.
#[bin(big, read_only)]
#[derive(Debug)]
pub(crate) struct TrackHeader {
    #[br(temp)]
    version: u8,

    #[br(pad_before = 2u32.bytes())]
    pub(crate) flags: u8,

    #[br(temp, ctx { version })]
    _created: Word,

    #[br(temp, ctx { version })]
    _modified: Word,

    pub(crate) id: u32,

    /// Presentation duration in the movie clock.
    #[br(pad_before = 4u32.bytes(), ctx { version })]
    pub(crate) duration: Word,

    /// After layer, group and volume.
    #[br(pad_before = 16u32.bytes())]
    pub(crate) matrix: [u8; 36],

    /// Width in 65,536ths of a pixel.
    pub(crate) width: u32,

    pub(crate) height: u32,
}

/// `mdhd`.
#[bin(big, read_only)]
#[derive(Debug)]
pub(crate) struct MediaHeader {
    #[br(temp)]
    version: u8,

    #[br(temp, pad_before = 3u32.bytes(), ctx { version })]
    _created: Word,

    #[br(temp, ctx { version })]
    _modified: Word,

    pub(crate) timescale: u32,

    #[br(ctx { version })]
    pub(crate) duration: Word,

    pub(crate) language: u16,
}

/// `hdlr`, up to the name.
#[bin(big, read_only)]
#[derive(Debug)]
pub(crate) struct Handler {
    /// `mhlr` in `QuickTime`, 0 in MP4.
    #[br(pad_before = 4u32.bytes())]
    pub(crate) component: [u8; 4],

    pub(crate) kind: [u8; 4],
}

impl Handler {
    /// Where the name starts.
    pub(crate) const LEN: usize = 24;
}

/// What a picture entry holds before its atoms, less the part every entry has.
#[bin(big, read_only)]
#[derive(Debug)]
pub(crate) struct Picture {
    #[br(pad_before = 16u32.bytes())]
    pub(crate) width: u16,

    #[br(pad_after = 46u32.bytes())]
    pub(crate) height: u16,

    #[br(temp, pad_after = 2u32.bytes())]
    _depth: u16,
}

impl Picture {
    pub(crate) const LEN: usize = 70;
}

/// What a sound entry holds before its atoms, less the part every entry has.
#[bin(big, read_only)]
#[derive(Debug)]
pub(crate) struct Sound {
    #[br(pad_after = 6u32.bytes())]
    pub(crate) version: u16,

    pub(crate) channels: u16,

    pub(crate) bits: u16,

    /// −2 if the sample tables describe coded frames, as they always do in MP4.
    #[br(map = u16::cast_signed, pad_after = 2u32.bytes())]
    pub(crate) compression: i16,

    /// In 65,536ths of a sample per second.
    pub(crate) rate: u32,
}

impl Sound {
    pub(crate) const LEN: usize = 20;
}

/// What `QuickTime`'s version 1 adds to [`Sound`].
#[bin(big, read_only)]
#[derive(Debug)]
pub(crate) struct SoundV1 {
    #[br(pad_before = 20u32.bytes(), pad_after = 4u32.bytes())]
    pub(crate) samples_per_packet: u32,

    #[br(pad_after = 4u32.bytes())]
    pub(crate) bytes_per_frame: u32,
}

impl SoundV1 {
    pub(crate) const LEN: usize = Sound::LEN + 16;
}

/// What `QuickTime`'s version 2 adds to [`Sound`], whose own values are then fixed and mean nothing.
#[bin(big, read_only)]
#[derive(Debug)]
pub(crate) struct SoundV2 {
    /// Where the entry's atoms start, from the start of the entry.
    #[br(pad_before = 20u32.bytes())]
    pub(crate) atoms: u32,

    #[br(map = f64::from_bits)]
    pub(crate) rate: f64,

    #[br(pad_after = 4u32.bytes())]
    pub(crate) channels: u32,

    pub(crate) bits: u32,

    /// What values of `lpcm` are like.
    pub(crate) format_flags: u32,

    pub(crate) bytes_per_packet: u32,

    pub(crate) samples_per_packet: u32,
}

impl SoundV2 {
    pub(crate) const LEN: usize = Sound::LEN + 36;
}

/// `trex`.
#[bin(big, read_only)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Defaults {
    #[br(pad_before = 4u32.bytes())]
    pub(crate) track: u32,

    pub(crate) entry: u32,

    pub(crate) duration: u32,

    pub(crate) size: u32,

    pub(crate) flags: u32,
}

/// `tfhd`.
#[bin(big, read_only)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct FragmentHeader {
    /// Which values follow. The top byte is the version.
    pub(crate) flags: u32,

    pub(crate) track: u32,

    #[br(if(flags & 0x1 != 0))]
    pub(crate) base: Option<u64>,

    #[br(if(flags & 0x2 != 0))]
    pub(crate) entry: Option<u32>,

    #[br(if(flags & 0x8 != 0))]
    pub(crate) duration: Option<u32>,

    #[br(if(flags & 0x10 != 0))]
    pub(crate) size: Option<u32>,

    #[br(if(flags & 0x20 != 0))]
    pub(crate) sample_flags: Option<u32>,
}

/// A full box with a single time value, as in `tfdt` and `mehd`.
#[bin(big, read_only)]
#[derive(Debug)]
pub(crate) struct TimedWord {
    #[br(temp)]
    version: u8,

    #[br(pad_before = 3u32.bytes(), ctx { version })]
    pub(crate) time: Word,
}

/// `trun`, up to its rows.
#[bin(big, read_only)]
#[derive(Debug)]
pub(crate) struct RunHeader {
    /// Which values follow, here and in each row. The top byte is the version.
    pub(crate) flags: u32,

    pub(crate) count: u32,

    /// Where its samples are, from the fragment's base. It is signed.
    #[br(if(flags & 0x1 != 0))]
    pub(crate) offset: Option<u32>,

    /// Flags for the first sample only.
    #[br(if(flags & 0x4 != 0))]
    pub(crate) first_flags: Option<u32>,
}
