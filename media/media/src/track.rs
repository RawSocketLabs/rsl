//! Tracks in the same terms for every container.

use std::fmt;

use media_isobmff::Code;
use media_types::{Clock, Packing, Span};

use crate::Codec;

/// Handler of closed captions.
const CLOSED_CAPTIONS: Code = Code(*b"clcp");

/// Handler of subtitles that are pictures.
const PICTURES: Code = Code(*b"subp");

/// One track of a [`Source`](crate::Source).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Track {
    /// Its place among the tracks that can be read, from 0. Packets name their track by it.
    pub index: u32,

    /// What it carries.
    pub kind: Kind,

    /// How it is coded. MP4 may change to another setup along the way, so it can have several, and a
    /// packet's `setup` counts into them. Nearly every track has one.
    pub setups: Vec<Setup>,

    /// Its language, as a code such as `eng` or `pt-BR`. `None` if the file gives none or says that it is
    /// not known.
    pub language: Option<String>,

    /// Its name, for people to read. Only from Matroska: the name in an MP4 file is mostly that of the
    /// program that wrote it.
    pub name: Option<String>,

    /// When it starts to play, with edits applied. Mostly at zero or close to it, but a recording of a
    /// stream can count from when the stream began. Tracks that start apart have to be played apart.
    /// `None` if its frames were not read, if it has none, or if its edits show none of them.
    pub start: Option<Moment>,

    /// How long it plays from there, with edits applied. `None` if the file does not say and its frames
    /// were not read, if it is to play to its end at another speed than normal, or if it is too long to
    /// count.
    pub length: Option<Length>,

    /// How fast its pictures follow each other, on a video track.
    pub frame_rate: Option<FrameRate>,
}

/// What a track carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// Pictures.
    Video,

    /// Sound.
    Audio,

    /// Subtitles, captions or other text. MP4 files do not always tell subtitles from the names of
    /// chapters.
    Subtitle,

    /// Anything else, such as time codes or commands for a player.
    Other,
}

impl Kind {
    /// From an MP4 track's handler.
    pub(crate) const fn of_handler(handler: Code) -> Self {
        match handler {
            Code::VIDE | Code::AUXV => Self::Video,
            Code::SOUN => Self::Audio,
            Code::SUBT | Code::SBTL | Code::TEXT | CLOSED_CAPTIONS | PICTURES => Self::Subtitle,
            _ => Self::Other,
        }
    }

    pub(crate) const fn of_matroska(kind: media_matroska::Kind) -> Self {
        match kind {
            media_matroska::Kind::Video => Self::Video,
            media_matroska::Kind::Audio => Self::Audio,
            media_matroska::Kind::Subtitle => Self::Subtitle,
            _ => Self::Other,
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Subtitle => "subtitle",
            Self::Other => "other",
        })
    }
}

/// One way that a track is coded.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Setup {
    /// The codec. If the frames are encrypted, that is what they decrypt to.
    pub codec: Codec,

    /// What the container calls it, such as `avc1` or `V_AV1`. For encrypted frames it is the name of
    /// that, such as `encv`.
    pub stored_name: String,

    /// What browsers and playlists call it, such as `avc1.64001F` or `mp4a.40.2`: the codec together with
    /// what a player has to know to tell whether it can play it. A web page can ask with
    /// `MediaSource.isTypeSupported('video/mp4; codecs="avc1.64001F"')`.
    ///
    /// `None` if the file does not say enough for it, or this crate does not know how the codec does it.
    ///
    /// In `WebM` files VP9 is often just `vp9`. That is all if the file does not say more, so the frames can
    /// still have more than 8 bits.
    pub codec_string: Option<String>,

    /// What was done to the codec's frames to store them.
    pub packing: Packing,

    /// Whether the frames are in another file.
    pub external: bool,

    /// Picture size and declared transparency, on a video track.
    pub picture: Option<Picture>,

    /// Sample rate and channels, on an audio track.
    pub sound: Option<Sound>,
}

/// Picture size and the container's declaration of transparency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Picture {
    /// Width in pixels as coded. A file may ask for it to be shown wider, turned or cut.
    pub width: u32,

    /// Height in the same terms.
    pub height: u32,

    /// Effective `AlphaMode` in Matroska or `WebM`. A value of 1 declares a mask in
    /// `BlockAddID` 1. The default is 0, and other values are preserved as stored.
    /// This describes the track without reading any frames. `None` for other containers.
    pub alpha_mode: Option<u64>,
}

/// Sample rate and channels, as the container gives them. The codec's own setup can differ and is then
/// right.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Sound {
    /// Samples per second. `None` if the file does not say, as some MP4 files do not above 65,535.
    pub rate: Option<f64>,

    /// Number of channels.
    pub channels: u32,

    /// Bits per value, for [`Codec::Pcm`] and in FLAC files. WAV files may store more than count, and this is how
    /// many count. For other codecs, containers mostly say 16 whatever is true.
    pub bits: Option<u32>,
}

impl Setup {
    /// What to call the codec in a message.
    pub(crate) fn coding(&self) -> String {
        match self.codec {
            Codec::Other => self.stored_name.clone(),
            codec => format!("{codec} ({})", self.stored_name),
        }
    }
}

impl Sound {
    /// A rate that is stored as a fraction, if it is none.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "it is a whole number that fits"
    )]
    pub(crate) fn whole(rate: f64) -> Option<u32> {
        let is_whole = rate.fract() == 0.0 && (1.0..=f64::from(u32::MAX)).contains(&rate);
        is_whole.then_some(rate as u32)
    }
}

/// A point on the timeline of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moment {
    /// Ticks since zero. Below that is what comes before it.
    pub ticks: i64,

    /// What one tick is.
    pub clock: Clock,
}

impl Moment {
    /// `ticks` of `clock` after zero.
    #[must_use]
    pub const fn new(ticks: i64, clock: Clock) -> Self {
        Self { ticks, clock }
    }

    /// Nanoseconds since zero, rounded to the nearest.
    pub(crate) fn nanoseconds(self) -> i128 {
        let after = Span::new(self.ticks.unsigned_abs(), self.clock).to_duration();
        let after = after.as_nanos().cast_signed();
        if self.ticks < 0 { -after } else { after }
    }
}

/// How long something lasts, and how that is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Length {
    /// The file says so, and its frames may disagree.
    Declared(Span),

    /// Worked out from the times of the frames.
    Counted(Span),
}

impl Length {
    /// The length itself.
    #[must_use]
    pub const fn span(self) -> Span {
        match self {
            Self::Declared(span) | Self::Counted(span) => span,
        }
    }

    /// Another length that is known in the same way.
    pub(crate) const fn with_span(self, span: Span) -> Self {
        match self {
            Self::Declared(_) => Self::Declared(span),
            Self::Counted(_) => Self::Counted(span),
        }
    }
}

/// How fast pictures follow each other, and how that is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FrameRate {
    /// The file says that each lasts this long.
    Declared(Span),

    /// Each lasts this long, except perhaps the last.
    Constant(Span),

    /// They do not all last as long.
    Varying {
        /// How many there are.
        frames: u64,

        /// How long they last together.
        over: Span,
    },
}

impl FrameRate {
    /// Frames per second, on average if it varies. `None` if they take no time.
    #[must_use]
    #[expect(clippy::cast_precision_loss, reason = "a rate for people to read")]
    pub fn per_second(self) -> Option<f64> {
        let (frames, over) = match self {
            Self::Declared(frame) | Self::Constant(frame) => (1, frame),
            Self::Varying { frames, over } => (frames, over),
        };
        let clock = f64::from(over.clock.ticks_per_second());
        (over.ticks > 0).then(|| frames as f64 * clock / over.ticks as f64)
    }
}
