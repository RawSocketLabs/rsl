//! Why a file can't be opened.

use std::io;
use std::path::PathBuf;

use media_isobmff::{Code, ErrorKind as Mp4Fault};
use media_matroska::{ErrorKind as MatroskaFault, Id};

use crate::Fault;
use crate::note::Notes;
use crate::show::Plain;

/// A file that can't be opened, and why.
#[derive(Debug, thiserror::Error)]
#[error("can't open {}", Plain(&path.to_string_lossy()))]
#[non_exhaustive]
pub struct Error {
    /// The file.
    pub path: PathBuf,

    /// What is wrong.
    #[source]
    pub kind: ErrorKind,
}

/// Why a file can't be opened.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The operating system could not read it.
    #[error(transparent)]
    Io(#[from] io::Error),

    /// It is a folder, a pipe or a device.
    #[error("it is not a regular file")]
    NotAFile,

    /// It holds nothing, as when a recording failed.
    #[error("it is empty")]
    Empty,

    /// It does not start as any file does that this crate reads.
    #[error("it is not an MP4, QuickTime, Matroska or WebM file")]
    UnknownFormat,

    /// It ends before its tracks are listed, or never lists them.
    #[error(
        "the list of its tracks is missing, as in an unfinished recording or download, or one piece of a \
         stream"
    )]
    NoTrackList(#[source] Fault),

    /// Its tracks are too damaged to be used, or it has none. This is the first damage, if any.
    #[error("it has no track that can be read")]
    NoTracks(#[source] Option<Fault>),

    /// It is damaged, or uses something that is not supported, before its tracks are known.
    #[error(transparent)]
    Unreadable(Fault),
}

impl ErrorKind {
    /// Why reading ended without a track. `end` is the fault that ended it, if that was not the end of the
    /// file, and `listed` says whether a list of tracks was seen.
    pub(crate) fn without_tracks(end: Option<Fault>, listed: bool, notes: &Notes) -> Self {
        match (notes.first_damage(), end) {
            (None, Some(fault)) if !listed => fault.into(),
            (first, end) => Self::NoTracks(first.cloned().or(end)),
        }
    }
}

impl From<Fault> for ErrorKind {
    /// What `fault` means before anything is known of the tracks.
    fn from(fault: Fault) -> Self {
        let is_missing = match &fault {
            Fault::Mp4(error) => matches!(
                error.kind,
                Mp4Fault::Truncated | Mp4Fault::Missing(Code::MOOV)
            ),
            Fault::Matroska(error) => matches!(
                error.kind,
                MatroskaFault::Truncated | MatroskaFault::Missing(Id::TRACKS)
            ),
        };
        if is_missing {
            Self::NoTrackList(fault)
        } else {
            Self::Unreadable(fault)
        }
    }
}
