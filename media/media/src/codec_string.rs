//! What browsers and playlists call a codec: its name, with what a player has to know to tell whether it can
//! play it.
//!
//! RFC 6381 has the form, and the names for H.264 and MPEG audio. Those for AV1 and VP9 are in section "Codecs
//! Parameter String" of their bindings to MP4, and that for H.265 is in annex E of ISO/IEC 14496-15.

use std::fmt::{self, Write};
use std::ops::{BitAnd, Shr};

use media_isobmff::{Code, Entry};
use media_matroska::{Color, ColorRange, Track as MatroskaTrack};

use crate::Codec;
use crate::av1::Unit;
use crate::coding::{Bits, Coding, MpegAudio};
use crate::look::Look;

/// What a codec string is made from.
pub(crate) struct CodecString<'a> {
    /// The sample entry that an MP4 file has for the codec.
    name: Code,

    /// The number of the codec in MPEG-4, if the sample entry is one for many.
    object_type: Option<u8>,

    /// What a decoder needs to start, as MP4 has it.
    setup: &'a [u8],

    /// What the container says about the colors.
    colors: Colors,
}

/// How colors are to be understood, as far as one place in a file says it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Colors {
    /// Those for the primaries, the transfer and the matrix. 2 stands for one that is not known.
    numbers: Option<[u32; 3]>,

    /// Whether black and white are the lowest and the highest value.
    is_full: Option<bool>,
}

impl CodecString<'_> {
    /// For what `entry` describes, looked for inside encryption.
    pub(crate) fn of_entry(entry: &Entry) -> Option<String> {
        let name = entry.original.unwrap_or(entry.codec);
        let setup = match &name.0 {
            b"avc1" | b"avc2" | b"avc3" | b"avc4" => entry.get(Code::AVCC),
            b"hvc1" | b"hev1" => entry.get(Code(*b"hvcC")),
            b"av01" => entry.get(Code(*b"av1C")),
            b"vp08" | b"vp09" => entry.get(Code(*b"vpcC")),
            _ => entry.decoder_setup(),
        };
        let string = CodecString {
            name,
            object_type: entry.object_type(),
            setup: setup.unwrap_or_default(),
            colors: Colors::of(Look::color_of(entry).as_ref()),
        };
        string.build()
    }

    /// For what `track` holds. A codec that `WebM` has is called what it is there, and any other what it is in
    /// MP4.
    pub(crate) fn of_matroska(track: &MatroskaTrack) -> Option<String> {
        let setup = track.setup();
        let setup = setup.as_deref().unwrap_or_default();
        let color = track.video.as_ref().and_then(|video| video.color.as_ref());
        let colors = Colors::of(color);
        let mut object_type = None;
        let name = match Codec::of_matroska(&track.codec) {
            Codec::Vp8 => return Some("vp8".into()),
            Codec::Vp9 => return Self::listed(setup, colors),
            Codec::Opus => return Some("opus".into()),
            Codec::Vorbis => return Some("vorbis".into()),
            Codec::H264 => *b"avc1",
            Codec::H265 => *b"hvc1",
            Codec::Av1 => *b"av01",
            Codec::Aac => {
                object_type = Some(0x40);
                *b"mp4a"
            }
            Codec::Mp3 | Codec::Mp2 | Codec::Mp1 => {
                object_type = Some(MpegAudio::object_type(track.audio?.rate));
                *b"mp4a"
            }
            Codec::Flac => *b"fLaC",
            Codec::Alac => *b"alac",
            Codec::Ac3 => *b"ac-3",
            Codec::Eac3 => *b"ec-3",
            _ => return None,
        };
        let string = CodecString {
            name: Code(name),
            object_type,
            setup,
            colors,
        };
        string.build()
    }

    /// `None` if the file does not say enough, or it is a codec whose string is not known here.
    fn build(&self) -> Option<String> {
        match &self.name.0 {
            b"avc1" | b"avc2" | b"avc3" | b"avc4" => self.h264(),
            b"hvc1" | b"hev1" => self.h265(),
            b"av01" => self.av1(),
            b"vp08" | b"vp09" => self.vp9(),
            b"mp4a" => self.mpeg4(),
            b"Opus" | b"fLaC" | b"alac" | b"ac-3" | b"ec-3" | b"wvtt" => {
                Some(self.name.to_string())
            }
            _ => None,
        }
    }

    /// Profile, constraints and level (RFC 6381 section 3.3).
    fn h264(&self) -> Option<String> {
        // The first sizes and counts come after them. No profile has the number 0.
        let (&[1, profile @ 1..=u8::MAX, constraints, level, ..], _) =
            self.setup.split_first_chunk::<7>()?
        else {
            return None;
        };
        let name = self.name;
        Some(format!("{name}.{profile:02X}{constraints:02X}{level:02X}"))
    }

    /// The number of the codec, and for MPEG-4 audio that of its kind (RFC 6381 section 3.3).
    fn mpeg4(&self) -> Option<String> {
        const MPEG4_AUDIO: u8 = 0x40;
        // Neither the lowest nor the highest number is one of a codec.
        let object_type = self
            .object_type
            .filter(|object| !matches!(object, 0 | 0xFF))?;
        let name = self.name;
        let mut string = format!("{name}.{object_type:02X}");
        if object_type == MPEG4_AUDIO {
            // The rate and the channels follow in the second byte.
            let (start, _) = self.setup.split_first_chunk::<2>()?;
            let kind = Bits::new(start).object().filter(|&kind| kind != 0)?;
            write!(string, ".{kind}").ok()?;
        }
        Some(string)
    }

    /// Profile, the profiles it is compatible with, tier and level, and the bytes of constraints up to the last
    /// that is not zero.
    fn h265(&self) -> Option<String> {
        // Ten more bytes come before the parameter sets. No level has the number 0.
        let (&[1, profile, a, b, c, d, ref rest @ ..], _) = self.setup.split_first_chunk::<23>()?
        else {
            return None;
        };
        let (constraints, &[level @ 1..=u8::MAX, ..]) = rest.split_first_chunk::<6>()? else {
            return None;
        };
        let space = ["", "A", "B", "C"][usize::from(profile.shr(6_u32))];
        let tier = if profile.bitand(0x20) == 0 { 'L' } else { 'H' };
        let profile = profile.bitand(0x1F);
        // The first profile is in the highest bit there, and in the lowest one here.
        let compatible = u32::from_be_bytes([a, b, c, d]).reverse_bits();
        let name = self.name;
        let mut string = format!("{name}.{space}{profile}.{compatible:X}.{tier}{level}");
        let last = constraints.iter().rposition(|&byte| byte != 0);
        for byte in &constraints[..last.map_or(0, |last| last + 1)] {
            write!(string, ".{byte:X}").ok()?;
        }
        Some(string)
    }

    /// Profile, level and tier, bits, and unless they are all as usual, whether there is color, how it is stored
    /// and what the numbers mean. The container's word on colors counts, and that of the header in the setup for
    /// what the container leaves open.
    fn av1(&self) -> Option<String> {
        const USUAL: &str = ".0.110.01.01.01.0";
        // The first byte has a bit that is always set, and the version, which is 1.
        let (&[0x81, start @ .., _], units) = self.setup.split_first_chunk::<4>()? else {
            return None;
        };
        let mut bits = Bits::new(&start);
        let (profile, level) = (bits.take(3)?, bits.take(5)?);
        let tier = if bits.take(1)? == 0 { 'M' } else { 'H' };
        let (is_deep, is_deepest) = (bits.take(1)? == 1, bits.take(1)? == 1);
        let depth = match (is_deep, is_deepest) {
            (false, _) => 8,
            (true, true) if profile == 2 => 12,
            (true, _) => 10,
        };
        let is_gray = bits.take(1)?;
        let (across, down, place) = (bits.take(1)?, bits.take(1)?, bits.take(2)?);
        let place = if (across, down) == (1, 1) { place } else { 0 };
        let colors = self.colors.or(Unit::colors(units)?);
        let is_full = u8::from(colors.is_full());
        let name = self.name;
        let string = format!(
            "{name}.{profile}.{level:02}{tier}.{depth:02}.{is_gray}.{across}{down}{place}.{colors}.{is_full}"
        );
        let short = string.strip_suffix(USUAL).map(Into::into);
        Some(short.unwrap_or(string))
    }

    /// VP8 has the same.
    fn vp9(&self) -> Option<String> {
        let &[
            1,
            _,
            _,
            _,
            profile,
            level,
            format,
            primaries,
            transfer,
            matrix,
            ..,
        ] = self.setup
        else {
            return None;
        };
        let numbers = [primaries, transfer, matrix].map(u32::from);
        let colors = Colors::new(Some(numbers), Some(format.bitand(1) == 1));
        let depth = format.shr(4_u32);
        let chroma = format.shr(1_u32).bitand(0b111);
        Self::vp(self.name, [profile, level, depth, chroma], colors)
    }

    /// From the numbered facts that Matroska may have for VP9. The short name is for the usual kind of VP9, so it
    /// is not enough if the facts tell of another.
    fn listed(setup: &[u8], colors: Colors) -> Option<String> {
        let [profile, level, depth, chroma] = Coding::vp9_facts(setup);
        let is_usual = profile.unwrap_or(0) == 0 && depth.unwrap_or(8) == 8;
        // These profiles are 4:2:0, usually with the samples of color where the first of brightness is.
        let chroma = chroma.or_else(|| matches!(profile, Some(0 | 2)).then_some(1));
        let long = match (profile, level, depth, chroma) {
            (Some(profile), Some(level), Some(depth), Some(chroma)) => {
                Self::vp(Code(*b"vp09"), [profile, level, depth, chroma], colors)
            }
            _ => None,
        };
        long.or_else(|| is_usual.then(|| "vp9".into()))
    }

    /// Profile, level and bits, and unless they are all as usual, how color is stored and what the numbers mean.
    fn vp(name: Code, facts: [u8; 4], colors: Colors) -> Option<String> {
        const USUAL: &str = ".01.01.01.01.00";
        let [profile, level, depth, chroma] = facts;
        // Some programs write 0 for a level that they do not know.
        if level == 0 || depth == 0 {
            return None;
        }
        let is_full = u8::from(colors.is_full());
        let string =
            format!("{name}.{profile:02}.{level:02}.{depth:02}.{chroma:02}.{colors}.{is_full:02}");
        let short = string.strip_suffix(USUAL).map(Into::into);
        Some(short.unwrap_or(string))
    }
}

impl Colors {
    /// What is not known, in each of the three lists of numbers.
    const UNKNOWN: u32 = 2;

    /// A codec string has two digits for each of `numbers`. The lists have no larger ones, so such a number is not
    /// known either.
    pub(crate) fn new(numbers: Option<[u32; 3]>, is_full: Option<bool>) -> Self {
        let numbers = numbers
            .map(|numbers| numbers.map(|number| if number < 100 { number } else { Self::UNKNOWN }));
        Self { numbers, is_full }
    }

    /// What a container says.
    fn of(color: Option<&Color>) -> Self {
        let Some(color) = color else {
            return Self::default();
        };
        let numbers = [color.primaries, color.transfer, color.matrix].map(u32::from);
        let is_full = match color.range {
            ColorRange::Full => Some(true),
            ColorRange::Limited => Some(false),
            _ => None,
        };
        let colors = Self::new(Some(numbers), is_full);
        if colors.numbers == Some([Self::UNKNOWN; 3]) {
            // MP4 has no way to leave the range open, so one that is not full says nothing there either.
            Self::new(None, is_full.filter(|&is_full| is_full))
        } else {
            colors
        }
    }

    /// With what `other` says about anything that is not known here.
    fn or(self, other: Self) -> Self {
        let numbers = match (self.numbers, other.numbers) {
            (Some(mut numbers), Some(others)) => {
                for (number, other) in numbers.iter_mut().zip(others) {
                    if *number == Self::UNKNOWN {
                        *number = other;
                    }
                }
                Some(numbers)
            }
            (numbers, others) => numbers.or(others),
        };
        let is_full = self.is_full.or(other.is_full);
        Self { numbers, is_full }
    }

    fn is_full(self) -> bool {
        self.is_full.unwrap_or_default()
    }
}

impl fmt::Display for Colors {
    /// If nothing says what the numbers are, those of high definition television are meant.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [primaries, transfer, matrix] = self.numbers.unwrap_or([1; 3]);
        write!(f, "{primaries:02}.{transfer:02}.{matrix:02}")
    }
}
