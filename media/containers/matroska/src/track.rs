//! Track entries (RFC 9559 section 5.1.4.1).

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::{BitAnd, BitOr};

use media_types::{Clock, Packing, Pcm, Track as Timing, Values};

use crate::ebml::{Field, Notes};
use crate::encode::Elements;
use crate::video::Video;
use crate::{Element, Error, ErrorKind, Id};

/// One track, as its entry describes it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Track {
    /// Its place among the tracks reported, from 0. Blocks and packets name it by this.
    pub index: u32,

    /// The number the file knows it by.
    pub number: u64,

    /// Identifier that stays the same when the file is remuxed. Files must have one.
    pub uid: Option<u64>,

    /// What it carries.
    pub kind: Kind,

    /// Matroska's name for the codec, such as `V_AV1`.
    pub codec: String,

    /// The codec's own setup data, as stored. [`Track::setup`] undoes `private_packing`.
    pub private: Option<Vec<u8>>,

    /// What was done to `private` before storing it.
    pub private_packing: Packing,

    /// Name for people to read.
    pub name: Option<String>,

    /// Its language.
    pub language: Language,

    /// Whether it can be played at all.
    pub enabled: bool,

    /// Whether a player may pick it without being asked.
    pub default: bool,

    /// Whether a player should show these subtitles even when subtitles are off.
    pub forced: bool,

    /// Size and look of the pictures, on a video track that gives a size.
    pub video: Option<Video>,

    /// Sample rate and channels, on an audio track.
    pub audio: Option<Audio>,

    /// What it has besides its frames and `private`, such as the setup of Dolby Vision, in the order stored.
    pub additions: Vec<Addition>,

    /// Clock, delays and frame packing. Its packets' times are in these ticks.
    pub timing: Timing,

    /// What Track Ticks are multiplied by, 1 in nearly every file. For any other value this crate
    /// gives the track's packets no times or durations.
    pub timestamp_scale: f64,

    /// Where the entry is.
    pub element: Element,

    /// Elements inside it, at any depth, that this crate does not interpret.
    pub other: Vec<Element>,
}

/// What a track carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    /// Pictures.
    Video,

    /// Sound.
    Audio,

    /// A mix of other kinds that the codec defines.
    Complex,

    /// A picture to lay over the video.
    Logo,

    /// Subtitles or captions.
    Subtitle,

    /// Buttons to lay over the video.
    Buttons,

    /// Commands for the player.
    Control,

    /// Timed metadata.
    Metadata,

    /// A type this crate has no name for.
    Other(u64),
}

impl From<u64> for Kind {
    /// From the `TrackType` element's value.
    fn from(stored: u64) -> Self {
        match stored {
            1 => Self::Video,
            2 => Self::Audio,
            3 => Self::Complex,
            16 => Self::Logo,
            17 => Self::Subtitle,
            18 => Self::Buttons,
            32 => Self::Control,
            33 => Self::Metadata,
            other => Self::Other(other),
        }
    }
}

impl From<Kind> for u64 {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Video => 1,
            Kind::Audio => 2,
            Kind::Complex => 3,
            Kind::Logo => 16,
            Kind::Subtitle => 17,
            Kind::Buttons => 18,
            Kind::Control => 32,
            Kind::Metadata => 33,
            Kind::Other(stored) => stored,
        }
    }
}

/// A track's language, in whichever form the file gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Language {
    /// A BCP 47 tag, such as `pt-BR`.
    Bcp47(String),

    /// Matroska's older form: an ISO 639-2 code, sometimes with a country, such as `por-br`.
    Matroska(String),

    /// The file does not say, which Matroska defines to mean English.
    Undeclared,
}

impl Language {
    /// The language's code. `eng` when the file does not say.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Bcp47(code) | Self::Matroska(code) => code,
            Self::Undeclared => "eng",
        }
    }
}

/// Something that extends a track's format (`BlockAdditionMapping`): data for the whole track, or a kind of
/// data stored beside its frames.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Addition {
    /// What it is (`BlockAddIDType`), as registered at IANA. One taken from MP4 has the four letters of the
    /// atom, such as 0x64766343 for the `dvcC` of Dolby Vision.
    pub kind: u64,

    /// What the data beside each frame is marked with (`BlockAddIDValue`), if there is any.
    pub id: Option<u64>,

    /// Name for people to read.
    pub name: Option<String>,

    /// The data for the whole track.
    pub data: Option<Vec<u8>>,
}

impl Addition {
    fn read(mapping: &Field<'_>, notes: &mut Notes) -> Result<Self, Error> {
        let (mut kind, mut id, mut name, mut data) = (None, None, None, None);
        for child in mapping.children() {
            let child = child?;
            match child.id() {
                Id::BLOCK_ADD_ID_TYPE => notes.fill_or_default(&child, &mut kind, Field::uint),
                Id::BLOCK_ADD_ID_VALUE => notes.fill(&child, &mut id, Field::uint),
                Id::BLOCK_ADD_ID_NAME => notes.fill(&child, &mut name, Field::text),
                Id::BLOCK_ADD_ID_EXTRA_DATA => notes.fill(&child, &mut data, Field::binary),
                _ => notes.other(child.element),
            }
        }
        Ok(Self {
            kind: kind.unwrap_or(0),
            id,
            name,
            data,
        })
    }
}

/// Sample rate and channels.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Audio {
    /// Samples per second as coded.
    pub rate: f64,

    /// Samples per second as played, where spectral band replication makes that differ.
    pub output_rate: f64,

    /// Number of channels.
    pub channels: u32,

    /// Bits per sample, given mostly for PCM.
    pub bit_depth: Option<u32>,
}

impl Audio {
    /// Sound that is played at the rate it is coded at.
    #[must_use]
    pub const fn new(rate: f64, channels: u32) -> Self {
        Self {
            rate,
            output_rate: rate,
            channels,
            bit_depth: None,
        }
    }

    /// Writes the element.
    pub(crate) fn write(&self, out: &mut Elements) {
        let mut audio = Elements::new();
        audio.float(Id::SAMPLING_FREQUENCY, self.rate);
        if self.output_rate.total_cmp(&self.rate).is_ne() {
            audio.float(Id::OUTPUT_SAMPLING_FREQUENCY, self.output_rate);
        }
        audio.uint(Id::CHANNELS, self.channels.into());
        if let Some(bit_depth) = self.bit_depth {
            audio.uint(Id::BIT_DEPTH, bit_depth.into());
        }
        out.binary(Id::AUDIO, audio.as_slice());
    }

    fn read(audio: &Field<'_>, notes: &mut Notes) -> Result<Self, Error> {
        let (mut rate, mut output_rate, mut channels, mut bit_depth) = (None, None, None, None);
        for child in audio.children() {
            let child = child?;
            match child.id() {
                Id::SAMPLING_FREQUENCY => notes.fill_or_default(&child, &mut rate, Self::rate),
                Id::OUTPUT_SAMPLING_FREQUENCY => {
                    notes.fill_or_default(&child, &mut output_rate, Self::rate);
                }
                Id::CHANNELS => notes.fill_or_default(&child, &mut channels, Field::nonzero_u32),
                Id::BIT_DEPTH => notes.fill(&child, &mut bit_depth, Field::nonzero_u32),
                _ => notes.other(child.element),
            }
        }
        let rate = rate.unwrap_or(8000.0);
        Ok(Self {
            rate,
            output_rate: output_rate.unwrap_or(rate),
            channels: channels.unwrap_or(1),
            bit_depth,
        })
    }

    /// Samples per second. A number so large that no clock can count them is damage.
    fn rate(field: &Field<'_>) -> Result<f64, Error> {
        let rate = field.positive()?;
        let fits = rate <= u32::MAX.into();
        fits.then_some(rate).ok_or_else(|| field.bad())
    }
}

impl Track {
    /// How the values of uncompressed sound are stored. `None` for any other codec, or if [`Audio::bit_depth`] is
    /// missing or one that [`Pcm`] can't state.
    #[must_use]
    pub fn pcm(&self) -> Option<Pcm> {
        let bits = u8::try_from(self.audio.as_ref()?.bit_depth?).ok()?;
        // Sections 3.4.33 to 3.4.35 of draft-ietf-cellar-codec-22.
        let whole = if bits == 8 {
            Values::Unsigned
        } else {
            Values::Signed
        };
        match self.codec.as_str() {
            "A_PCM/INT/LIT" => Pcm::new(whole, bits, false),
            "A_PCM/INT/BIG" => Pcm::new(whole, bits, true),
            "A_PCM/FLOAT/IEEE" => Pcm::new(Values::Float, bits, false),
            _ => None,
        }
    }

    /// Whether its blocks count in Segment Ticks, so that their times are known.
    #[expect(clippy::float_cmp, reason = "1 is stored exactly")]
    pub(crate) fn is_timed(&self) -> bool {
        self.timestamp_scale == 1.0
    }

    /// Reads the entry of the track that will be number `index` in the list.
    pub(crate) fn read(entry: &Field<'_>, index: u32, notes: &mut Notes) -> Result<Self, Error> {
        let (mut number, mut uid, mut kind, mut codec) = (None, None, None, None);
        let (mut private, mut name, mut language, mut bcp_47) = (None, None, None, None);
        let (mut enabled, mut default, mut forced) = (None, None, None);
        let (mut frame, mut delay, mut preroll, mut scale) = (None, None, None, None);
        let (mut video, mut audio, mut additions) = (None, None, Vec::new());
        let mut encodings = None;
        for child in entry.children() {
            let child = child?;
            match child.id() {
                Id::TRACK_NUMBER => notes.fill(&child, &mut number, Field::nonzero),
                Id::TRACK_UID => notes.fill(&child, &mut uid, Field::nonzero),
                Id::TRACK_TYPE => notes.fill(&child, &mut kind, Field::nonzero),
                Id::CODEC_ID => notes.fill(&child, &mut codec, Field::text),
                Id::CODEC_PRIVATE => notes.fill(&child, &mut private, Field::binary),
                Id::NAME => notes.fill(&child, &mut name, Field::text),
                Id::LANGUAGE => notes.fill_or_default(&child, &mut language, Field::text),
                Id::LANGUAGE_BCP_47 => notes.fill(&child, &mut bcp_47, Field::text),
                Id::FLAG_ENABLED => notes.fill_or_default(&child, &mut enabled, Field::flag),
                Id::FLAG_DEFAULT => notes.fill_or_default(&child, &mut default, Field::flag),
                Id::FLAG_FORCED => notes.fill_or_default(&child, &mut forced, Field::flag),
                Id::DEFAULT_DURATION => notes.fill(&child, &mut frame, Field::nonzero),
                Id::CODEC_DELAY => notes.fill_or_default(&child, &mut delay, Field::uint),
                Id::SEEK_PRE_ROLL => notes.fill_or_default(&child, &mut preroll, Field::uint),
                Id::TRACK_TIMESTAMP_SCALE => {
                    notes.fill_or_default(&child, &mut scale, Field::positive);
                }
                Id::VIDEO => {
                    let picture = Video::read(&child, notes);
                    notes.check(picture.and_then(|picture| child.set(&mut video, picture)));
                }
                Id::AUDIO => {
                    let format = Audio::read(&child, notes);
                    notes.check(format.and_then(|format| child.set(&mut audio, format)));
                }
                Id::BLOCK_ADDITION_MAPPING => {
                    let addition = Addition::read(&child, notes);
                    additions.extend(notes.checked(addition));
                }
                Id::CONTENT_ENCODINGS => {
                    let read = Encodings::read(&child, notes);
                    let read = read.and_then(|list| child.set(&mut encodings, list));
                    if notes.checked(read).is_none() {
                        encodings = Some(Encodings::unreadable());
                    }
                }
                _ => notes.other(child.element),
            }
        }
        let missing = |id| entry.element.error(ErrorKind::Missing(id));
        let encodings = encodings.unwrap_or_default();
        let mut timing = Timing::new(Clock::NANOSECONDS);
        timing.frame = frame;
        timing.delay = delay.unwrap_or(0);
        timing.preroll = preroll.unwrap_or(0);
        timing.packing = encodings.packing(Encodings::BLOCKS);
        let language = match (bcp_47, language) {
            (Some(tag), _) => Language::Bcp47(tag),
            (None, Some(code)) => Language::Matroska(code),
            (None, None) => Language::Undeclared,
        };
        Ok(Self {
            index,
            number: number.ok_or_else(|| missing(Id::TRACK_NUMBER))?,
            uid,
            kind: kind.ok_or_else(|| missing(Id::TRACK_TYPE))?.into(),
            codec: codec.ok_or_else(|| missing(Id::CODEC_ID))?,
            private,
            private_packing: encodings.packing(Encodings::PRIVATE),
            name,
            language,
            enabled: enabled.unwrap_or(true),
            default: default.unwrap_or(true),
            forced: forced.unwrap_or(false),
            video,
            audio,
            additions,
            timing,
            timestamp_scale: scale.unwrap_or(1.0),
            element: entry.element.clone(),
            other: notes.take_other(),
        })
    }

    /// The codec's setup data as the codec wants it. `None` if there is none, or if
    /// `private_packing` is one that can't be undone.
    #[must_use]
    pub fn setup(&self) -> Option<Cow<'_, [u8]>> {
        self.private_packing.unpack(self.private.as_deref()?)
    }
}

/// What was done to a track's frames and setup data before they were stored: each step and the
/// scope bits that say what it was done to.
#[derive(Default)]
struct Encodings(Vec<(u64, Packing)>);

impl Encodings {
    /// Scope bit for frames.
    const BLOCKS: u64 = 1;

    /// Scope bit for the setup data.
    const PRIVATE: u64 = 2;

    /// For a list with a fault in it, or a second list: something was done, but not known what.
    fn unreadable() -> Self {
        Self(vec![(u64::MAX, Packing::Unknown)])
    }

    /// Any fault spoils the whole list, because frames unpacked wrongly look like good ones.
    fn read(list: &Field<'_>, notes: &mut Notes) -> Result<Self, Error> {
        let mut steps = Vec::new();
        for child in list.children() {
            let child = child?;
            match child.id() {
                Id::CONTENT_ENCODING => steps.push(Self::step(&child, notes)?),
                _ => notes.other(child.element),
            }
        }
        Ok(Self(steps))
    }

    fn step(encoding: &Field<'_>, notes: &mut Notes) -> Result<(u64, Packing), Error> {
        let (mut scope, mut kind, mut compression) = (None, None, None);
        for child in encoding.children() {
            let child = child?;
            match child.id() {
                Id::CONTENT_ENCODING_SCOPE => {
                    child.fill_unless_empty(&mut scope, Field::nonzero)?;
                }
                Id::CONTENT_ENCODING_TYPE => child.fill_unless_empty(&mut kind, Field::uint)?,
                Id::CONTENT_COMPRESSION => {
                    child.set(&mut compression, Self::compression(&child, notes)?)?;
                }
                _ => notes.other(child.element),
            }
        }
        let missing = encoding
            .element
            .error(ErrorKind::Missing(Id::CONTENT_COMPRESSION));
        let packing = match kind.unwrap_or(0) {
            0 => compression.ok_or(missing)?,
            1 => Packing::Encrypted,
            _ => Packing::Unknown,
        };
        Ok((scope.unwrap_or(Self::BLOCKS), packing))
    }

    fn compression(compression: &Field<'_>, notes: &mut Notes) -> Result<Packing, Error> {
        let (mut algorithm, mut settings) = (None, None);
        for child in compression.children() {
            let child = child?;
            match child.id() {
                Id::CONTENT_COMP_ALGO => child.fill_unless_empty(&mut algorithm, Field::uint)?,
                Id::CONTENT_COMP_SETTINGS => child.fill(&mut settings, Field::binary)?,
                _ => notes.other(child.element),
            }
        }
        Ok(match algorithm.unwrap_or(0) {
            0 => Packing::Zlib,
            3 => Packing::Stripped(settings.unwrap_or_default()),
            _ => Packing::Unknown,
        })
    }

    /// What was done to whatever the bit `scope` names. [`Packing`] can't say that there was more
    /// than one step, or that a step was done to another step's settings (scope bit 4).
    fn packing(&self, scope: u64) -> Packing {
        let known = Self::BLOCKS.bitor(Self::PRIVATE);
        if self
            .0
            .iter()
            .any(|(covers, _)| covers.bitor(known) != known)
        {
            return Packing::Unknown;
        }
        let mut steps = self
            .0
            .iter()
            .filter(|(covers, _)| covers.bitand(scope) != 0);
        match (steps.next(), steps.next()) {
            (None, _) => Packing::Whole,
            (Some((_, only)), None) => only.clone(),
            _ => Packing::Unknown,
        }
    }
}
