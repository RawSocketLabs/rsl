//! Why a file could not be read, and where.

use core::error;
use core::fmt;

/// What is wrong with a file and the byte it is wrong at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    /// Offset in the file.
    pub at: u64,

    /// What is wrong there.
    pub kind: ErrorKind,
}

impl Error {
    pub(crate) const fn new(at: u64, kind: ErrorKind) -> Self {
        Self { at, kind }
    }
}

/// What is wrong with a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The file ended, and no stream had started in it.
    NoStream,

    /// More streams run side by side than this crate accepts.
    TooManyStreams,

    /// Unfinished packets together need too many separate byte ranges.
    TooManyFragments,

    /// So much looks like a page and is none that it would take too long to look at all of it.
    TooDamaged,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "byte {}: {}", self.at, self.kind)
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::NoStream => "no Ogg stream starts before here",
            Self::TooManyStreams => "too many streams",
            Self::TooManyFragments => "too many pieces of unfinished Ogg packets",
            Self::TooDamaged => "too damaged to find the pages",
        })
    }
}

impl error::Error for Error {}
