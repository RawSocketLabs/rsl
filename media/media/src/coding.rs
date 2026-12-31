//! How a codec is stored in MP4, put in the terms of Matroska.
//!
//! What a decoder needs to start is the same in both, with a different wrapping for each codec. The names that
//! Matroska uses and what goes with them are in the codec mappings of its specification, a draft beside RFC
//! 9559.

use std::ops::{BitAnd, Shl, Shr};

use media_isobmff::{Code, Entry};
use media_matroska::{Addition, Audio};
use media_types::Clock;

use crate::{Codec, Refusal};

/// How Matroska stores a codec.
#[derive(Debug, PartialEq)]
pub(crate) struct Coding {
    /// What Matroska calls it.
    pub(crate) id: &'static str,

    /// What a decoder needs before the first frame, if anything.
    pub(crate) setup: Option<Vec<u8>>,

    /// The atom of the sample entry that all of this is from, if there is one.
    pub(crate) atom: Option<Code>,

    /// The sound that comes out.
    pub(crate) audio: Option<Audio>,

    /// How many samples a decoder drops at the start by itself, counted 48,000 to a second. Only Opus says so.
    pub(crate) skip: u16,

    /// Sound that every frame gives, however short the file says it is, in samples of what is stored.
    pub(crate) frame: Option<u32>,
}

/// What the setup of AAC says (ISO/IEC 14496-3, `AudioSpecificConfig`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Aac {
    /// Samples in a second, as they are stored.
    pub(crate) rate: Option<u32>,

    /// Those that come out, if that is not the same.
    pub(crate) output: Option<u32>,

    pub(crate) channels: u32,

    /// Samples in a frame, of those that are stored.
    pub(crate) frame: Option<u32>,
}

/// What the header of a frame of MPEG audio says (ISO/IEC 11172-3 section 2.4.1.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MpegAudio {
    pub(crate) layer: u8,

    /// Samples in a second.
    pub(crate) rate: Option<u32>,

    pub(crate) channels: u32,

    /// Samples in the frame.
    pub(crate) frame: u32,
}

/// Reads fields of any number of bits, the highest first.
pub(crate) struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Coding {
    /// Opus always counts this many samples in a second.
    pub(crate) const OPUS_RATE: u32 = 48_000;

    /// How long a decoder of Opus takes to settle, in nanoseconds (RFC 7845 section 4.6).
    pub(crate) const OPUS_PREROLL: u64 = 80_000_000;

    /// What Matroska calls Opus.
    pub(crate) const OPUS: &str = "A_OPUS";

    /// Channels for each number that AC-3 has for a set of them, without the one for low frequencies.
    const AC3_CHANNELS: [u32; 8] = [2, 1, 2, 3, 3, 4, 4, 5];

    /// Says how to store what `entry` describes. `first` has the first bytes of the first frame, and `clock` is
    /// that of the track.
    pub(crate) fn of_entry(entry: &Entry, first: &[u8], clock: Clock) -> Result<Self, Refusal> {
        let code = entry.original.unwrap_or(entry.codec);
        let codec = Codec::of_entry(entry);
        // The setup of Dolby Vision that does not build on a plain picture would be lost.
        if matches!(&code.0, b"dvh1" | b"dvhe" | b"dav1" | b"dva1" | b"dvav") {
            return Err(Refusal::Codec(format!("Dolby Vision ({code})")));
        }
        let coding = match codec {
            Codec::H264 => Self::of_h264(entry),
            Codec::H265 => Self::of_h265(entry),
            Codec::Av1 => Self::of_av1(entry),
            Codec::Vp8 => Some(Self::new("V_VP8")),
            Codec::Vp9 => Some(Self::of_vp9(entry)),
            Codec::Aac => Self::of_aac(entry, clock),
            Codec::Mp3 | Codec::MpegAudio => Self::of_mpeg_audio(entry, first, clock),
            Codec::Opus => Self::of_opus(entry),
            Codec::Flac => Self::of_flac(entry),
            Codec::Ac3 => Self::of_ac3(entry, clock),
            Codec::Eac3 => Self::of_eac3(entry, clock),
            _ => return Err(Refusal::Codec(Self::name(entry))),
        };
        coding.ok_or_else(|| Refusal::Setup(codec.to_string()))
    }

    /// What to call the codec of `entry` in a message.
    pub(crate) fn name(entry: &Entry) -> String {
        let code = entry.original.unwrap_or(entry.codec);
        match Codec::of_entry(entry) {
            Codec::Other => code.to_string(),
            codec => format!("{codec} ({code})"),
        }
    }

    /// Whether a `WebM` file may have it.
    pub(crate) fn is_in_webm(&self) -> bool {
        matches!(self.id, "V_VP8" | "V_VP9" | "V_AV1" | Self::OPUS)
    }

    const fn new(id: &'static str) -> Self {
        Self {
            id,
            setup: None,
            atom: None,
            audio: None,
            skip: 0,
            frame: None,
        }
    }

    /// With the contents of `code` as the setup, if there are at least so many bytes.
    fn copied(id: &'static str, entry: &Entry, code: Code, least: usize) -> Option<Self> {
        let setup = entry.get(code).filter(|setup| setup.len() >= least)?;
        Some(Self {
            setup: Some(setup.to_vec()),
            atom: Some(code),
            ..Self::new(id)
        })
    }

    /// Some files have the parameter sets between the frames only, where not every reader looks.
    fn of_h264(entry: &Entry) -> Option<Self> {
        let coding = Self::copied("V_MPEG4/ISO/AVC", entry, Code::AVCC, 7)?;
        let sets = coding.setup.as_ref()?[5].bitand(0x1F);
        (sets > 0).then_some(coding)
    }

    /// An atom that Matroska has the contents of, including the setup of Dolby Vision and that of the layer that improves
    /// its pictures.
    pub(crate) fn extension(addition: &Addition) -> Option<(Code, &[u8])> {
        let kind = u32::try_from(addition.kind).ok()?.to_be_bytes();
        let least = match &kind {
            b"dvcC" | b"dvvC" => 5,
            b"avcE" | b"hvcE" => 1,
            _ => return None,
        };
        let data = addition.data.as_deref()?;
        (data.len() >= least).then_some((Code(kind), data))
    }

    /// Profiles with no ordinary base picture have different color semantics.
    pub(crate) fn needs_dolby(setup: &[u8]) -> bool {
        // A truncated configuration can still identify the profile.
        // With profile 10, require explicit base-layer compatibility.
        match setup.get(2).map(|profile| profile.shr(1_u32)) {
            Some(5) => true,
            Some(10) => setup.get(4).is_none_or(|flags| flags.shr(4_u32) == 0),
            _ => false,
        }
    }

    /// Whether the Matroska addition requires a Dolby Vision decoder.
    pub(crate) fn is_only_dolby(addition: &Addition) -> bool {
        let Ok(kind) = u32::try_from(addition.kind) else {
            return false;
        };
        matches!(&kind.to_be_bytes(), b"dvcC" | b"dvvC")
            && addition.data.as_deref().is_some_and(Self::needs_dolby)
    }

    fn of_h265(entry: &Entry) -> Option<Self> {
        let coding = Self::copied("V_MPEGH/ISO/HEVC", entry, Code(*b"hvcC"), 23)?;
        let record = coding.setup.as_ref()?;
        // For hev1 the first retained sample may supply all three sets.
        // The copy planner checks that sample once the cut is known.
        let in_band = entry.codec == Code(*b"hev1") && record[0] == 1;
        (record[22] > 0 || in_band).then_some(coding)
    }

    fn of_av1(entry: &Entry) -> Option<Self> {
        let code = Code(*b"av1C");
        Some(Self {
            setup: Some(Self::av1_setup(entry.get(code)?)?),
            atom: Some(code),
            ..Self::new("V_AV1")
        })
    }

    /// Copies the record between MP4 and Matroska only if all its units fit.
    pub(crate) fn av1_setup(bytes: &[u8]) -> Option<Vec<u8>> {
        let mut setup = media_av1::Setup::new(bytes).ok()?;
        setup.units.all(|unit| unit.is_ok()).then(|| bytes.to_vec())
    }

    /// Profile, level, bits and how color is stored, as far as Matroska has them for VP9: a number for which one it
    /// is, its size, and its value.
    pub(crate) fn vp9_facts(setup: &[u8]) -> [Option<u8>; 4] {
        let mut facts = [None; 4];
        let mut left = setup;
        while let Some((&[id @ 1..=4, 1, value], rest)) = left.split_first_chunk() {
            facts[usize::from(id) - 1] = Some(value);
            left = rest;
        }
        facts
    }

    /// Everything a decoder needs is in the frames. The profile and such help a player to tell whether it can
    /// play them, and Matroska has them as a list of numbered facts.
    fn of_vp9(entry: &Entry) -> Self {
        const CODE: Code = Code(*b"vpcC");
        let coding = Self::new("V_VP9");
        let Some(&[1, _, _, _, profile, level, format, ..]) = entry.get(CODE) else {
            return coding;
        };
        let depth = format.shr(4_u32);
        let chroma = format.shr(1_u32).bitand(0b111);
        Self {
            setup: Some(vec![1, 1, profile, 2, 1, level, 3, 1, depth, 4, 1, chroma]),
            atom: Some(CODE),
            ..coding
        }
    }

    fn of_aac(entry: &Entry, clock: Clock) -> Option<Self> {
        let setup = entry.decoder_setup()?;
        let aac = Aac::read(setup, entry.audio?.channels)?;
        let rate = aac.rate.unwrap_or(clock.ticks_per_second());
        let mut audio = Audio::new(rate.into(), aac.channels);
        audio.output_rate = aac.output.unwrap_or(rate).into();
        Some(Self {
            setup: Some(setup.to_vec()),
            atom: Some(Code::ESDS),
            audio: Some(audio),
            frame: aac.frame,
            ..Self::new("A_AAC")
        })
    }

    /// MP4 does not say the layer, so the header of the first frame has to.
    fn of_mpeg_audio(entry: &Entry, first: &[u8], clock: Clock) -> Option<Self> {
        let header = MpegAudio::read(first)?;
        let id = match header.layer {
            1 => "A_MPEG/L1",
            2 => "A_MPEG/L2",
            _ => "A_MPEG/L3",
        };
        Some(Self {
            atom: Some(Code::ESDS),
            audio: Some(Self::as_stored(entry, clock)?),
            frame: Some(header.frame),
            ..Self::new(id)
        })
    }

    /// `dOps` is the header of RFC 7845 section 5.1 without its first word, and with the high bytes first.
    pub(crate) fn of_opus(entry: &Entry) -> Option<Self> {
        const CODE: Code = Code(*b"dOps");
        let body = entry.get(CODE)?;
        let (&[0, channels], numbers) = body.split_first_chunk()? else {
            return None;
        };
        let (&skip, numbers) = numbers.split_first_chunk()?;
        let (&rate, numbers) = numbers.split_first_chunk()?;
        let (&gain, numbers) = numbers.split_first_chunk()?;
        let (&family, mapping) = numbers.split_first()?;
        let skip = u16::from_be_bytes(skip);
        let has_mapping = mapping.len() >= 2 + usize::from(channels);
        if channels == 0 || (family > 0 && !has_mapping) {
            return None;
        }
        let mut setup = b"OpusHead\x01".to_vec();
        setup.push(channels);
        setup.extend(skip.to_le_bytes());
        setup.extend(u32::from_be_bytes(rate).to_le_bytes());
        setup.extend(u16::from_be_bytes(gain).to_le_bytes());
        setup.push(family);
        if family > 0 {
            setup.extend(&mapping[..2 + usize::from(channels)]);
        }
        Some(Self {
            setup: Some(setup),
            atom: Some(CODE),
            audio: Some(Audio::new(Self::OPUS_RATE.into(), channels.into())),
            skip,
            ..Self::new(Self::OPUS)
        })
    }

    /// Makes a decoder of Opus drop this many samples at the start.
    pub(crate) fn set_skip(&mut self, skip: u16) {
        self.skip = skip;
        if let Some(stored) = self.setup.as_mut().and_then(|setup| setup.get_mut(10..12)) {
            stored.copy_from_slice(&skip.to_le_bytes());
        }
    }

    /// `dfLa` has the metadata blocks of RFC 9639 without the word that a FLAC file starts with.
    fn of_flac(entry: &Entry) -> Option<Self> {
        const CODE: Code = Code(*b"dfLa");
        /// A block's header, and the first block, STREAMINFO.
        const LEAST: usize = 4 + 34;
        let blocks = entry.get(CODE)?.get(4..)?;
        let info = blocks.get(4..LEAST)?;
        if blocks[0].bitand(0x7F) != 0 {
            return None;
        }
        let mut bits = Bits::new(&info[10..]);
        let rate = bits.take(20)?;
        let channels = bits.take(3)? + 1;
        let depth = bits.take(5)? + 1;
        let mut audio = Audio::new(rate.into(), channels);
        audio.bit_depth = Some(depth);
        Some(Self {
            setup: Some([b"fLaC", blocks].concat()),
            atom: Some(CODE),
            audio: Some(audio),
            ..Self::new("A_FLAC")
        })
    }

    /// ETSI TS 102 366 annex F: rate 2, stream 5, mode 3 and channels 3 bits, then one for low frequencies.
    fn of_ac3(entry: &Entry, clock: Clock) -> Option<Self> {
        const CODE: Code = Code(*b"dac3");
        let mut audio = Self::as_stored(entry, clock)?;
        let mut atom = None;
        if let Some(setup) = entry.get(CODE) {
            let mut bits = Bits::new(setup);
            bits.take(10)?;
            audio.channels = bits.ac3_channels()?;
            atom = Some(CODE);
        }
        Some(Self {
            atom,
            audio: Some(audio),
            frame: Some(1536),
            ..Self::new("A_AC3")
        })
    }

    /// The same annex: 13 bits of rate, 3 for the count of streams, and then for the first of those rate 2,
    /// stream 5, one that is not used, one for an associated service, mode 3, and the same as in AC-3.
    fn of_eac3(entry: &Entry, clock: Clock) -> Option<Self> {
        const CODE: Code = Code(*b"dec3");
        let mut audio = Self::as_stored(entry, clock)?;
        let mut atom = None;
        if let Some(setup) = entry.get(CODE) {
            let mut bits = Bits::new(setup);
            bits.take(28)?;
            audio.channels = bits.ac3_channels()?;
            atom = Some(CODE);
        }
        Some(Self {
            atom,
            audio: Some(audio),
            ..Self::new("A_EAC3")
        })
    }

    /// What the entry says of the sound itself. It is made for few channels and low rates, so this is only for
    /// what nothing else tells.
    fn as_stored(entry: &Entry, clock: Clock) -> Option<Audio> {
        let stored = entry.audio?;
        let rate = if stored.rate > 0.0 {
            stored.rate
        } else {
            clock.ticks_per_second().into()
        };
        (stored.channels > 0).then(|| Audio::new(rate, stored.channels))
    }
}

impl Aac {
    /// Channels for each number from 1 on that AAC has for a set of them, or 0 where it has none.
    const CHANNELS: [u32; 14] = [1, 2, 3, 4, 5, 6, 8, 0, 0, 0, 7, 8, 24, 8];

    /// Samples in a second for each number that AAC has for a rate.
    const RATES: [u32; 13] = [
        96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
        8000, 7350,
    ];

    /// `channels` is for a setup that lists them one by one.
    pub(crate) fn read(setup: &[u8], channels: u32) -> Option<Self> {
        let mut bits = Bits::new(setup);
        let mut object = bits.object()?;
        let rate = bits.rate()?;
        let set = bits.take(4)?;
        let mut channels = match set {
            0 => channels,
            _ => *Self::CHANNELS.get(usize::try_from(set - 1).ok()?)?,
        };
        if channels == 0 {
            return None;
        }
        // Both kinds of HE-AAC store half the rate, and the second also stores stereo as one channel.
        let is_parametric = object == 29;
        let mut output = None;
        if object == 5 || is_parametric {
            output = Some(bits.rate()?);
            object = bits.object()?;
        }
        if is_parametric && channels == 1 {
            channels = 2;
        }
        let (mut frame, is_general) = (None, matches!(object, 1..=4 | 6 | 7 | 17 | 19..=23));
        if is_general {
            let is_short = bits.take(1)? == 1;
            frame = Some(match (object, is_short) {
                (23, false) => 512,
                (23, true) => 480,
                (_, false) => 1024,
                (_, true) => 960,
            });
            // The rest is only looked at for the sign that the rate is really twice as high.
            let depends = bits.take(1)? == 1;
            if depends {
                bits.take(14)?;
            }
            bits.take(1)?;
            if output.is_none() && set != 0 {
                output = bits.doubled();
            }
        }
        Some(Self {
            rate: Some(rate).filter(|&rate| rate > 0),
            output,
            channels,
            frame,
        })
    }
}

impl MpegAudio {
    /// The number that MPEG-4 has for sound with so many samples in a second. MPEG-2 added the lower rates, and
    /// has its own.
    pub(crate) fn object_type(rate: f64) -> u8 {
        if rate > 24_000.0 { 0x6B } else { 0x69 }
    }

    /// `None` if the frame does not start with a header.
    pub(crate) fn read(frame: &[u8]) -> Option<Self> {
        let &[0xFF, second, third, fourth, ..] = frame else {
            return None;
        };
        if second.bitand(0xE0) != 0xE0 {
            return None;
        }
        let version = second.shr(3_u32).bitand(0b11);
        let is_first_version = version == 0b11;
        let (layer, frame) = match second.shr(1_u32).bitand(0b11) {
            1 if is_first_version => (3, 1152),
            1 => (3, 576),
            2 => (2, 1152),
            3 => (1, 384),
            _ => return None,
        };
        let rate = [44_100, 48_000, 32_000].get(usize::from(third.shr(2_u32).bitand(0b11)));
        // The second version halves them, and one that was never a standard does so again.
        let divisor = match version {
            0b11 => Some(1),
            0b10 => Some(2),
            0b00 => Some(4),
            _ => None,
        };
        let is_single = fourth.shr(6_u32) == 0b11;
        Some(Self {
            layer,
            rate: rate.zip(divisor).map(|(rate, divisor)| rate / divisor),
            channels: if is_single { 1 } else { 2 },
            frame,
        })
    }
}

impl<'a> Bits<'a> {
    pub(crate) const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    /// The next `count` bits, at most 32 of them.
    pub(crate) fn take(&mut self, count: usize) -> Option<u32> {
        let mut value = 0_u32;
        for at in self.at..self.at + count {
            let byte = *self.bytes.get(at / 8)?;
            let bit = byte.shr(7 - at % 8).bitand(1);
            value = value.shl(1_u32) + u32::from(bit);
        }
        self.at += count;
        Some(value)
    }

    /// The kind of AAC and its relatives (ISO/IEC 14496-3, `GetAudioObjectType`).
    pub(crate) fn object(&mut self) -> Option<u32> {
        match self.take(5)? {
            31 => Some(32 + self.take(6)?),
            object => Some(object),
        }
    }

    /// Samples in a second, as AAC stores that.
    fn rate(&mut self) -> Option<u32> {
        match self.take(4)? {
            15 => self.take(24),
            index => Aac::RATES.get(usize::try_from(index).ok()?).copied(),
        }
    }

    /// The rate that HE-AAC gives, if it is mentioned after everything else. Decoders that do not know it then
    /// play the rest.
    fn doubled(&mut self) -> Option<u32> {
        let is_mentioned = self.take(11)? == 0x2B7 && self.object()? == 5 && self.take(1)? == 1;
        if is_mentioned { self.rate() } else { None }
    }

    pub(crate) fn ac3_channels(&mut self) -> Option<u32> {
        let set = usize::try_from(self.take(3)?).ok()?;
        Some(Coding::AC3_CHANNELS[set] + self.take(1)?)
    }
}
