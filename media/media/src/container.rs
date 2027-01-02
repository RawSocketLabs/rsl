//! What a new file can be.

use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

use crate::new_file::NewFile;
use crate::{Action, Error, ErrorKind, Format, Source};

/// What a new file is to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Container {
    /// MP4, M4A and their like.
    Mp4 {
        /// Whether to put its frames into fragments, and how long each has to be at least.
        ///
        /// With `None` the file starts with an index of everything in it. That is what to use for a file that is
        /// kept or downloaded. With fragments, the start only describes the tracks, and each piece says what is in
        /// it, so a web page can hand them to a player one by one. That is what Media Source Extensions need.
        ///
        /// Each fragment has what plays at about the same time of all tracks. It starts with a keyframe of the first
        /// video track, so it can last much longer than this if those are rare: a file with only one has a single
        /// fragment until its pictures end. Sound alone, or what is left of it after the pictures, is divided by
        /// time. With [`Duration::ZERO`] each keyframe starts a fragment, and each second of such sound.
        ///
        /// Pictures are taken as for a Matroska file: see [`Source::range`](crate::Source::range).
        fragments: Option<Duration>,
    },

    /// `QuickTime`.
    QuickTime,

    /// Matroska.
    Matroska,

    /// `WebM`, the part of Matroska that browsers play.
    WebM,

    /// MPEG transport stream with one H.264 video track from MP4 or `QuickTime`.
    ///
    /// Select a complete `avc1` track. The first picture must be an IDR. Timestamps
    /// must fit a 90 kHz clock exactly. Planning writes a temporary file, including
    /// when only inspecting the plan. No picture is decoded or re-encoded.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// let movie = media::open("talk.mp4")?;
    /// let plan = movie.only(media::Kind::Video).plan_as(media::Container::MpegTs)?;
    /// assert_eq!(plan.result().format(), media::Format::MpegTs);
    /// # Ok(()) }
    /// ```
    MpegTs,

    /// WAV, which stores sound as it is, sample after sample. Nothing is copied into one yet, only
    /// [converted](crate::Source::convert).
    Wav,

    /// FLAC, which makes sound smaller without losing any of it. Nothing is copied into one yet either.
    Flac,

    /// A single Opus audio stream in Ogg, in 20 ms packets. Input rates from 8,000
    /// through 384,000 Hz are accepted. The stream records the original rate in its
    /// header and plays at 48,000 Hz.
    OggOpus {
        /// Total encoded bits per second, including packet headers. With
        /// `None`, 64,000 for mono and 128,000 for stereo. See
        /// [`media_opus::Encoder::bitrate`] for supported values.
        bitrate: Option<u32>,
    },
}

impl Container {
    /// What a file of this name should be, by what it ends in. An MP4 file has no fragments then.
    #[must_use]
    pub fn of_name(path: impl AsRef<Path>) -> Option<Self> {
        let ending = path.as_ref().extension().and_then(OsStr::to_str)?;
        Some(match &ending.to_ascii_lowercase()[..] {
            "mp4" | "m4a" | "m4b" | "m4v" => Self::Mp4 { fragments: None },
            "mov" => Self::QuickTime,
            "mkv" | "mka" | "mks" | "mk3d" => Self::Matroska,
            "webm" | "weba" => Self::WebM,
            "ts" => Self::MpegTs,
            "wav" => Self::Wav,
            "flac" => Self::Flac,
            "opus" | "ogg" => Self::OggOpus { bitrate: None },
            _ => return None,
        })
    }

    /// The same for a file that is to be made, if there is none of that name yet.
    ///
    /// [`Source::plan`] and [`Source::convert`] ask this first. To know it before a source is opened is good where
    /// that takes long, as with [`spool`](crate::spool).
    ///
    /// # Errors
    /// If there is a file already, or the name does not say what it is to be.
    pub fn of_new(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref();
        let container = Self::of_name(path).ok_or(ErrorKind::UnknownName);
        let container = container.and_then(|to| NewFile::check_free(path).map(|()| to));
        container.map_err(|kind| Error::new(Action::Write, path, kind))
    }

    /// The same kind of file as `source`, without fragments.
    ///
    /// # Errors
    /// If this crate can't make files of that kind yet.
    pub fn of_source(source: &Source) -> Result<Self, Error> {
        Ok(match source.format() {
            Format::Mp4 { .. } => Self::Mp4 { fragments: None },
            Format::QuickTime { .. } => Self::QuickTime,
            Format::Matroska => Self::Matroska,
            Format::WebM => Self::WebM,
            format @ (Format::Flac
            | Format::Wav
            | Format::MpegTs
            | Format::Ogg
            | Format::Jpeg
            | Format::Png
            | Format::Avif
            | Format::Heic) => {
                let kind = ErrorKind::OtherFormat(format);
                return Err(Error::new(Action::Copy, source.origin().name(), kind));
            }
        })
    }

    /// How long the fragments of a new file are to be, if it is to have any.
    pub(crate) const fn fragments(self) -> Option<Duration> {
        match self {
            Self::Mp4 { fragments } => fragments,
            _ => None,
        }
    }
}
