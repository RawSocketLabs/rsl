//! How a codec is stored in Matroska, put in the terms of MP4.

use std::ops::{BitAnd, BitOr, BitOrAssign, RangeInclusive, Shl, Shr};

use media_isobmff::{Code, NewEntry, WriteError};
use media_matroska::{Color, ColorRange, Track as MatroskaTrack};

use crate::coding::{Aac, Bits, Coding, MpegAudio};
use crate::{Codec, Refusal};

/// How long the frames of a sound are, and how many samples it has in a second.
#[derive(Clone, Copy, Debug)]
pub(super) struct Sounding {
    codec: Codec,

    /// Samples in a second, if that is known without a frame.
    rate: Option<u32>,

    /// Samples in every frame, if that is the same for all.
    frame: Option<u32>,

    /// Samples that a decoder drops at the start by itself.
    pub(super) skip: u32,
}

/// What an MP4 file says of a codec.
pub(super) struct Coded {
    pub(super) entry: NewEntry,

    /// How many frames before any other one have to be decoded for that one to come out right.
    pub(super) preroll: u16,
}

/// The setup of H.265 (ISO/IEC 14496-15, `HEVCDecoderConfigurationRecord`).
pub(super) struct Hevc<'a>(&'a [u8]);

/// What the header of an AC-3 frame says (ETSI TS 102 366 section 4.3).
struct Ac3 {
    /// The same in the terms of MP4: the contents of `dac3`.
    setup: [u8; 3],

    rate: u32,

    channels: u32,
}

/// What the first metadata block of FLAC says (RFC 9639 section 8.2).
struct Flac {
    rate: u32,

    channels: u32,

    depth: u16,
}

/// What the header of a VP9 keyframe says (section 7.2 of the VP9 bitstream specification).
struct Vp9 {
    profile: u8,

    level: u8,

    depth: u8,

    /// The number that MP4 has for how colors are stored: 1 for 4:2:0, 2 for 4:2:2 and 3 for 4:4:4.
    chroma: u8,

    is_full: bool,
}

impl Sounding {
    /// `None` if this crate can't tell for its codec.
    pub(super) fn of(track: &MatroskaTrack) -> Option<Self> {
        let audio = track.audio.as_ref()?;
        let setup = track.setup();
        let setup = setup.as_deref().unwrap_or_default();
        let codec = Codec::of_matroska(&track.codec);
        let sounding = Self {
            codec,
            rate: None,
            frame: None,
            skip: 0,
        };
        Some(match codec {
            Codec::Aac => {
                let aac = Aac::read(setup, audio.channels)?;
                Self {
                    rate: aac.rate,
                    frame: Some(aac.frame?),
                    ..sounding
                }
            }
            Codec::Opus => {
                let skip = setup.get(10..12).and_then(|skip| skip.try_into().ok());
                Self {
                    rate: Some(Coding::OPUS_RATE),
                    skip: skip.map_or(0, u16::from_le_bytes).into(),
                    ..sounding
                }
            }
            Codec::Flac => Self {
                rate: Some(Flac::read(setup)?.rate),
                ..sounding
            },
            Codec::Ac3 => Self {
                frame: Some(1536),
                ..sounding
            },
            Codec::Mp3 | Codec::Mp2 | Codec::Mp1 => sounding,
            _ => return None,
        })
    }

    /// Samples in a second. `first` has the first bytes of the first frame.
    pub(super) fn rate(&self, first: &[u8]) -> Option<u32> {
        let in_frame = || match self.codec {
            Codec::Ac3 => Some(Ac3::read(first)?.rate),
            Codec::Mp3 | Codec::Mp2 | Codec::Mp1 => MpegAudio::read(first)?.rate,
            _ => None,
        };
        self.rate.or_else(in_frame).filter(|&rate| rate > 0)
    }

    /// Samples in a frame that starts with these bytes. It takes no more than [`ENOUGH`](Self::ENOUGH).
    pub(super) fn count(&self, start: &[u8]) -> Option<u32> {
        let in_frame = || match self.codec {
            Codec::Opus => Coding::opus_length(start),
            Codec::Flac => Flac::length(start),
            Codec::Mp3 | Codec::Mp2 | Codec::Mp1 => Some(MpegAudio::read(start)?.frame),
            _ => None,
        };
        self.frame.or_else(in_frame).filter(|&count| count > 0)
    }

    /// Bytes at the start of a frame that say how long it is, for every codec.
    pub(super) const ENOUGH: u64 = 16;
}

impl Coded {
    /// Bytes of the first frame to have at hand, or of the first keyframe of a video.
    pub(super) const ENOUGH: u64 = 64;

    /// Whether a track of this codec can go into an MP4 file.
    pub(super) const fn is_known(codec: Codec) -> bool {
        matches!(
            codec,
            Codec::H264
                | Codec::H265
                | Codec::Av1
                | Codec::Vp9
                | Codec::Aac
                | Codec::Mp3
                | Codec::Mp2
                | Codec::Mp1
                | Codec::Ac3
                | Codec::Opus
                | Codec::Flac
        )
    }

    /// What to call the codec of `track` in a message.
    pub(super) fn name(track: &MatroskaTrack) -> String {
        match Codec::of_matroska(&track.codec) {
            Codec::Other => track.codec.clone(),
            codec => format!("{codec} ({})", track.codec),
        }
    }

    /// Says how to store the codec of `track`. `first` has the first bytes of its first frame, or of its first
    /// keyframe if it is video. `has_sets` is whether frames of H.265 have parameter sets in them.
    pub(super) fn of(track: &MatroskaTrack, first: &[u8], has_sets: bool) -> Result<Self, Refusal> {
        let codec = Codec::of_matroska(&track.codec);
        if !Self::is_known(codec) {
            return Err(Refusal::Codec(Self::name(track)));
        }
        let setup = track.setup();
        let setup = setup.as_deref().unwrap_or_default();
        let damaged = || Refusal::Setup(codec.to_string());
        if track.audio.is_some() {
            return Self::sound(codec, track, setup, first).ok_or_else(damaged);
        }
        let video = track.video.as_ref();
        let video = video.filter(|video| video.width > 0 && video.height > 0);
        let video = video.ok_or_else(|| Refusal::Setup("video".into()))?;
        let too_large = |_| Refusal::Mp4(WriteError::TooLarge(Code::STSD));
        let width = u16::try_from(video.width).map_err(too_large)?;
        let height = u16::try_from(video.height).map_err(too_large)?;
        let [name, atom] = match codec {
            Codec::H264 => [Code(*b"avc1"), Code::AVCC],
            Codec::H265 if has_sets => [Code(*b"hev1"), Code(*b"hvcC")],
            Codec::H265 => [Code(*b"hvc1"), Code(*b"hvcC")],
            Codec::Av1 => [Code(*b"av01"), Code(*b"av1C")],
            _ => [Code(*b"vp09"), Code(*b"vpcC")],
        };
        let body = match codec {
            Codec::H264 => Self::checked(setup, 7, |setup| setup[5].bitand(0x1F)),
            Codec::H265 if has_sets => Hevc::of(setup).map(|_| setup.to_vec()),
            Codec::H265 => Hevc::of(setup).and_then(|hevc| hevc.closed()),
            Codec::Av1 => Self::checked(setup, 4, |setup| setup[0]),
            _ => Vp9::of(track, setup, first).map(|vp9| vp9.setup(video.color.as_ref())),
        };
        let mut entry = NewEntry::picture(name, width, height);
        entry.push(atom, &body.ok_or_else(damaged)?);
        Ok(Self { entry, preroll: 0 })
    }

    /// `setup`, if there are at least so many bytes and `sign` of it is not 0.
    fn checked(setup: &[u8], least: usize, sign: fn(&[u8]) -> u8) -> Option<Vec<u8>> {
        (setup.len() >= least && sign(setup) != 0).then(|| setup.to_vec())
    }

    fn sound(codec: Codec, track: &MatroskaTrack, setup: &[u8], first: &[u8]) -> Option<Self> {
        const MP4A: Code = Code(*b"mp4a");
        let sounding = Sounding::of(track)?;
        let rate = sounding.rate(first)?;
        let entry = |code, channels: u32| {
            let channels = u16::try_from(channels).ok()?;
            Some(NewEntry::sound(code, channels, rate))
        };
        let mut preroll = 0;
        let entry = match codec {
            Codec::Aac => {
                let aac = Aac::read(setup, track.audio.as_ref()?.channels)?;
                let mut entry = entry(MP4A, aac.channels)?;
                entry.push_esds(0x40, Some(setup));
                preroll = 1;
                entry
            }
            Codec::Opus => {
                let (channels, body) = Self::opus(setup)?;
                let mut entry = entry(Code(*b"Opus"), channels)?;
                entry.push(Code(*b"dOps"), &body);
                let settled = u64::from(rate) * Coding::OPUS_PREROLL / 1_000_000_000;
                let frame = u64::from(sounding.count(first)?);
                preroll = u16::try_from(settled.div_ceil(frame)).ok()?;
                entry
            }
            Codec::Flac => {
                let flac = Flac::read(setup)?;
                let entry = entry(Code(*b"fLaC"), flac.channels)?;
                let mut entry = entry.with_bits(flac.depth);
                entry.push(Code(*b"dfLa"), &Flac::blocks(setup)?);
                entry
            }
            Codec::Ac3 => {
                let ac3 = Ac3::read(first)?;
                let mut entry = entry(Code(*b"ac-3"), ac3.channels)?;
                entry.push(Code(*b"dac3"), &ac3.setup);
                entry
            }
            _ => {
                let header = MpegAudio::read(first)?;
                let mut entry = entry(MP4A, header.channels)?;
                // MPEG-2 added the lower rates, and has its own number.
                let object_type = if rate > 24_000 { 0x6B } else { 0x69 };
                entry.push_esds(object_type, None);
                entry
            }
        };
        Some(Self { entry, preroll })
    }

    /// Channels and `dOps`, which has the header of RFC 7845 section 5.1 without its first word, and with the
    /// high bytes first.
    fn opus(setup: &[u8]) -> Option<(u32, Vec<u8>)> {
        let (version, fields) = setup.strip_prefix(b"OpusHead")?.split_first()?;
        let (&[channels, skip @ .., gain_low, gain_high, family], mapping) =
            fields.split_first_chunk::<10>()?;
        let [skip_low, skip_high, rate @ ..] = skip;
        let has_mapping = mapping.len() >= 2 + usize::from(channels);
        // The high bits count versions that differ in more than what they add (RFC 7845 section 5.1).
        if version.shr(4_u32) != 0 || channels == 0 || (family > 0 && !has_mapping) {
            return None;
        }
        let mut body = vec![0, channels, skip_high, skip_low];
        body.extend(u32::from_le_bytes(rate).to_be_bytes());
        body.extend([gain_high, gain_low, family]);
        if family > 0 {
            body.extend(&mapping[..2 + usize::from(channels)]);
        }
        Some((channels.into(), body))
    }
}

impl Flac {
    /// `setup` starts like a FLAC file.
    fn read(setup: &[u8]) -> Option<Self> {
        let info = setup.strip_prefix(b"fLaC")?;
        let is_info = info.first()?.bitand(0x7F) == 0 && info.len() >= 4 + 34;
        let mut bits = Bits::new(info.get(14..)?);
        let rate = bits.take(20)?;
        let channels = bits.take(3)? + 1;
        let depth = u16::try_from(bits.take(5)? + 1).ok()?;
        is_info.then_some(Self {
            rate,
            channels,
            depth,
        })
    }

    /// The contents of `dfLa`: all metadata blocks, of which only the last says that it is. Programs that leave
    /// some out do not always correct that.
    fn blocks(setup: &[u8]) -> Option<Vec<u8>> {
        const LAST: u8 = 0x80;
        let mut body = [&[0; 4], setup.strip_prefix(b"fLaC")?].concat();
        let (mut at, mut last) = (4, 4);
        while at < body.len() {
            let &[kind, a, b, c] = body.get(at..at + 4)?.first_chunk()?;
            body[at] = kind.bitand(0x7F);
            last = at;
            at += 4 + u32::from_be_bytes([0, a, b, c]) as usize;
        }
        body[last].bitor_assign(LAST);
        (at == body.len()).then_some(body)
    }

    /// How many samples a frame gives, by its first bytes (RFC 9639 section 9.1.1).
    fn length(frame: &[u8]) -> Option<u32> {
        let (&[0xFF, 0xF8 | 0xF9, sizes, _, number], _) = frame.split_first_chunk()? else {
            return None;
        };
        // The number of the frame or sample takes as many bytes as it starts with ones, or one byte if it
        // starts with none.
        let after = match number.leading_ones() {
            0 => 5,
            ones @ 2..=7 => 4 + ones as usize,
            _ => return None,
        };
        let size = u32::from(sizes.shr(4_u32));
        match size {
            0 => None,
            1 => Some(192),
            2..=5 => Some(144_u32.shl(size)),
            6 => Some(u32::from(*frame.get(after)?) + 1),
            7 => {
                let stored = frame.get(after..after + 2)?.try_into().ok()?;
                let stored = u16::from_be_bytes(stored);
                (stored < u16::MAX).then(|| u32::from(stored) + 1)
            }
            _ => Some(1_u32.shl(size)),
        }
    }
}

impl<'a> Hevc<'a> {
    /// Bytes before the arrays of parameter sets.
    const FIXED: usize = 23;

    /// The kinds of NAL unit that are parameter sets: video, sequence and picture.
    const SETS: RangeInclusive<u8> = 32..=34;

    /// `None` if it has no parameter sets at all.
    pub(super) fn of(setup: &'a [u8]) -> Option<Self> {
        let count = *setup.get(Self::FIXED - 1)?;
        (count > 0).then_some(Self(setup))
    }

    /// Bytes that the size of each NAL unit takes in the frames.
    pub(super) fn size_len(&self) -> u8 {
        self.0[21].bitand(0b11) + 1
    }

    /// Whether a NAL unit that starts with this byte is a parameter set, or `None` if it is a part of the
    /// picture, before which all of those come.
    pub(super) fn is_set(first: u8) -> Option<bool> {
        let kind = first.shr(1_u32).bitand(0x3F);
        (kind >= 32).then(|| Self::SETS.contains(&kind))
    }

    /// The same, saying that no frame has parameter sets of its own. ffmpeg leaves open whether there are any.
    fn closed(&self) -> Option<Vec<u8>> {
        let mut setup = self.0.to_vec();
        let mut at = Self::FIXED;
        for _ in 0..setup[Self::FIXED - 1] {
            let &[kind, high, low] = setup.get(at..)?.first_chunk()?;
            if Self::SETS.contains(&kind.bitand(0x3F)) {
                setup[at] = kind.bitor(0x80);
            }
            at += 3;
            for _ in 0..u16::from_be_bytes([high, low]) {
                let &size = setup.get(at..)?.first_chunk()?;
                at += 2 + usize::from(u16::from_be_bytes(size));
            }
        }
        (at <= setup.len()).then_some(setup)
    }
}

impl Ac3 {
    /// Samples in a second for each number that AC-3 has for a rate.
    const RATES: [u32; 3] = [48_000, 44_100, 32_000];

    fn read(frame: &[u8]) -> Option<Self> {
        let mut bits = Bits::new(frame);
        let is_frame = bits.take(16)? == 0x0B77;
        bits.take(16)?;
        let rate = bits.take(2)?;
        let size = bits.take(6)?;
        let version = bits.take(5)?;
        let service = bits.take(3)?;
        let mode = bits.take(3)?;
        // How loud the middle and the back are to be mixed into fewer channels, or whether two are Dolby Surround.
        let has_middle = mode.bitand(1) != 0 && mode != 1;
        let has_back = mode.bitand(4) != 0;
        for _ in [has_middle, has_back, mode == 2].iter().filter(|has| **has) {
            bits.take(2)?;
        }
        let low = bits.take(1)?;
        let samples = *Self::RATES.get(usize::try_from(rate).ok()?)?;
        // Later versions are E-AC-3, which is laid out in another way.
        if !is_frame || version > 10 {
            return None;
        }
        let fields: [(u32, u32); 7] = [
            (rate, 2),
            (version, 5),
            (service, 3),
            (mode, 3),
            (low, 1),
            (size.shr(1_u32), 5),
            (0, 5),
        ];
        let word = fields.iter();
        let word = word.fold(0_u32, |word, &(field, bits)| word.shl(bits).bitor(field));
        let [_, setup @ ..] = word.to_be_bytes();
        let mut stored = Bits::new(&setup);
        stored.take(10)?;
        Some(Self {
            setup,
            // Versions 9 and 10 halve it.
            rate: samples.shr(version.saturating_sub(8)),
            channels: stored.ac3_channels()?,
        })
    }
}

impl Vp9 {
    /// The most samples in a second and in a picture for each level (annex A of the VP9 bitstream
    /// specification).
    const LEVELS: [(u64, u64, u8); 14] = [
        (829_440, 36_864, 10),
        (2_764_800, 73_728, 11),
        (4_608_000, 122_880, 20),
        (9_216_000, 245_760, 21),
        (20_736_000, 552_960, 30),
        (36_864_000, 983_040, 31),
        (83_558_400, 2_228_224, 40),
        (160_432_128, 2_228_224, 41),
        (311_951_360, 8_912_896, 50),
        (588_251_136, 8_912_896, 51),
        (1_176_502_272, 8_912_896, 52),
        (1_176_502_272, 35_651_584, 60),
        (2_353_004_544, 35_651_584, 61),
        (4_706_009_088, 35_651_584, 62),
    ];

    /// What `setup` lists, and what the first keyframe says of the rest. Few files have the list.
    fn of(track: &MatroskaTrack, setup: &[u8], first: &[u8]) -> Option<Self> {
        let mut listed = [None; 4];
        let mut left = setup;
        while let Some((&[id @ 1..=4, 1, value], rest)) = left.split_first_chunk() {
            listed[usize::from(id) - 1] = Some(value);
            left = rest;
        }
        let in_frame = Self::read(first);
        let field =
            |at: usize, of: fn(&Self) -> u8| listed[at].or_else(|| in_frame.as_ref().map(of));
        Some(Self {
            profile: field(0, |header| header.profile)?,
            level: listed[1].or_else(|| Self::level(track))?,
            depth: field(2, |header| header.depth)?,
            chroma: field(3, |header| header.chroma)?,
            is_full: in_frame.is_some_and(|header| header.is_full),
        })
    }

    /// 0 if it is larger than any.
    fn level(track: &MatroskaTrack) -> Option<u8> {
        let video = track.video.as_ref()?;
        let size = u64::from(video.width) * u64::from(video.height);
        let frame = track.timing.frame.filter(|&frame| frame > 0);
        let rate = frame.map_or(0, |frame| {
            let samples = u128::from(size) * 1_000_000_000 / u128::from(frame);
            u64::try_from(samples).unwrap_or(u64::MAX)
        });
        let mut levels = Self::LEVELS.iter();
        let level = levels.find(|(rates, sizes, _)| rate <= *rates && size <= *sizes);
        Some(level.map_or(0, |&(_, _, level)| level))
    }

    /// `None` if it is not a keyframe.
    fn read(frame: &[u8]) -> Option<Self> {
        const SRGB: u32 = 7;
        let mut bits = Bits::new(frame);
        let is_frame = bits.take(2)? == 0b10;
        let profile = bits.take(1)? + 2 * bits.take(1)?;
        if profile == 3 {
            bits.take(1)?;
        }
        // Whether it stands for an earlier one, depends on others, is shown, and is safe against losses.
        let is_key = bits.take(2)? == 0;
        bits.take(2)?;
        if !is_frame || !is_key || bits.take(24)? != 0x49_83_42 {
            return None;
        }
        let depth = match profile {
            0 | 1 => 8,
            _ => 10 + 2 * bits.take(1)?,
        };
        let is_srgb = bits.take(3)? == SRGB;
        let is_full = is_srgb || bits.take(1)? == 1;
        let has_choice = profile % 2 == 1;
        let chroma = match (is_srgb, has_choice) {
            (true, _) => 3,
            (false, false) => 1,
            // Whether there are fewer across and fewer down.
            (false, true) => match (bits.take(1)?, bits.take(1)?) {
                (1, 1) => 1,
                (1, 0) => 2,
                (0, 0) => 3,
                _ => return None,
            },
        };
        Some(Self {
            profile: u8::try_from(profile).ok()?,
            level: 0,
            depth: u8::try_from(depth).ok()?,
            chroma,
            is_full,
        })
    }

    /// The contents of `vpcC`.
    fn setup(&self, color: Option<&Color>) -> Vec<u8> {
        let is_full = match color.map(|color| color.range) {
            Some(ColorRange::Full) => true,
            Some(ColorRange::Limited) => false,
            _ => self.is_full,
        };
        // 2 stands for what is not known, in every one of the three lists.
        let colors = color.map_or([2; 3], |color| {
            let numbers = [color.primaries, color.transfer, color.matrix];
            numbers.map(|number| u8::try_from(number).unwrap_or(2))
        });
        let format = self.depth.shl(4_u32).bitor(self.chroma.shl(1_u32));
        let format = format.bitor(u8::from(is_full));
        let start = [1, 0, 0, 0, self.profile, self.level, format];
        [&start[..], &colors, &[0, 0]].concat()
    }
}
