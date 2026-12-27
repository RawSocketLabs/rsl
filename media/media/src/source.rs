//! An open file.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::input::Input;
use crate::note::Notes;
use crate::{Coverage, Error, ErrorKind, Length, Matroska, Mp4, Note, Track};

/// How every Matroska file starts: the ID of its EBML header.
const EBML: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];

/// Opens a file and finds out what is in it. The name plays no part in that.
///
/// The frames are not read, so this is fast however large the file is. What it takes grows with the tables
/// that say where frames are, not with what they claim.
///
/// # Errors
/// If it can't be read, is not media, or is too damaged for any track to be read. With less damage
/// it opens, and [`Source::notes`] and [`Source::coverage`] say what is wrong.
pub fn open(path: impl AsRef<Path>) -> Result<Source, Error> {
    let path = path.as_ref();
    Source::read(path).map_err(|kind| Error {
        path: path.into(),
        kind,
    })
}

/// A file that was opened with [`open`].
///
/// `Display` gives what a person wants to know about it: a line for the file, one for each track, and
/// what was noted.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    path: PathBuf,
    size: u64,
    length: Option<Length>,
    tracks: Vec<Track>,
    notes: Vec<Note>,
    coverage: Coverage,
    stored: Stored,
}

/// What a file holds, as its container stores it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Stored {
    /// An MP4 or `QuickTime` file.
    Mp4(Mp4),

    /// A Matroska or `WebM` file.
    Matroska(Matroska),
}

/// What kind of file it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Format {
    /// MP4, M4A and their like.
    Mp4 {
        /// Whether samples may come in fragments, as in a stream.
        fragmented: bool,
    },

    /// `QuickTime`, mostly named `.mov`. A file that does not say what it is counts as this.
    QuickTime {
        /// Whether samples may come in fragments.
        fragmented: bool,
    },

    /// Matroska, mostly named `.mkv`.
    Matroska,

    /// `WebM`, the part of Matroska that browsers play.
    WebM,
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Mp4 { .. } => "MP4",
            Self::QuickTime { .. } => "QuickTime",
            Self::Matroska => "Matroska",
            Self::WebM => "WebM",
        })
    }
}

impl Source {
    /// Bytes that an MP4 file needs for the name of its first atom.
    const SMALLEST: u64 = 8;

    fn read(path: &Path) -> Result<Self, ErrorKind> {
        let mut input = Input::open(path)?;
        let mut notes = Notes::default();
        let (stored, coverage) = if input.bytes.starts_with(&EBML) {
            let (stored, coverage) = Matroska::read(&mut input, &mut notes)?;
            (Stored::Matroska(stored), coverage)
        } else if input.len < Self::SMALLEST {
            return Err(ErrorKind::UnknownFormat);
        } else {
            let (stored, coverage) = Mp4::read(&mut input, &mut notes)?;
            (Stored::Mp4(stored), coverage)
        };
        let tracks = match &stored {
            Stored::Mp4(stored) => stored.describe(),
            Stored::Matroska(stored) => stored.describe(),
        };
        let length = match &stored {
            Stored::Mp4(_) => Mp4::length(&tracks),
            Stored::Matroska(stored) => stored.length(),
        };
        Ok(Self {
            path: path.into(),
            size: input.len,
            length,
            tracks,
            notes: notes.finish(),
            coverage,
            stored,
        })
    }

    /// The path it was opened by.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Its size in bytes.
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.size
    }

    /// What kind of file it is, by its contents.
    #[must_use]
    pub fn format(&self) -> Format {
        match &self.stored {
            Stored::Mp4(stored) => stored.format(),
            Stored::Matroska(stored) => stored.format(),
        }
    }

    /// How long it plays. For MP4 that is from the start of its first track to the end of its last, in
    /// nanoseconds unless one track is both.
    #[must_use]
    pub const fn length(&self) -> Option<Length> {
        self.length
    }

    /// Its tracks that can be read, in the order of the file. There is at least one.
    #[must_use]
    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// What is damaged, and what was not read.
    #[must_use]
    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    /// How much of it was read.
    #[must_use]
    pub const fn coverage(&self) -> &Coverage {
        &self.coverage
    }

    /// Everything that was read, as the file stores it.
    #[must_use]
    pub const fn stored(&self) -> &Stored {
        &self.stored
    }
}
