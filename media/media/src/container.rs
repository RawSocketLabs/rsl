//! What a new file can be.

use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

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
            _ => return None,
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
