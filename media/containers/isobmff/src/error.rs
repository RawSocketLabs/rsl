//! Why a file could not be read, and where.

use core::error;
use core::fmt;

use crate::Code;

/// What went wrong and the byte it went wrong at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// Offset in the source of the atom or value at fault.
    pub at: u64,

    /// What is wrong with it.
    pub kind: ErrorKind,
}

impl Error {
    pub(crate) const fn new(at: u64, kind: ErrorKind) -> Self {
        Self { at, kind }
    }
}

/// What is wrong with the input.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// It does not start with an atom that an MP4 or `QuickTime` file can start with.
    NotMp4,

    /// These bytes are not an atom's size and code.
    BadAtom,

    /// An atom leaves its size open where its end has to be known.
    OpenSize(Code),

    /// An atom runs past the end of the one that holds it.
    Overrun(Code),

    /// The input ends before the atom does.
    Truncated,

    /// An atom that has to be held whole is over this crate's limit, in bytes or in how much it
    /// lists.
    TooLarge(Code),

    /// The file lists more tracks than this crate accepts.
    TooManyTracks,

    /// A required atom is absent, or comes later than a reader that never goes back can use it.
    Missing(Code),

    /// An atom that may appear once appears again, or a second track has the same ID. The first is
    /// used. Or two atoms do the same job: then `co64` is used and not `stco`, `stsz` and not `stz2`.
    Duplicate(Code),

    /// An atom is too short, or holds a value it may not have.
    BadValue(Code),

    /// No track has this ID.
    UnknownTrack(u32),

    /// These samples and all after them are left out, because this atom does not say enough about
    /// them, or says they are in another file.
    Samples {
        /// The atom at fault: a table, or `dref` if the samples are in another file.
        table: Code,

        /// How many samples come before them.
        from: u64,
    },

    /// This table describes more samples than the file has sizes for. The rest are left out.
    Surplus(Code),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "byte {}: ", self.at)?;
        match &self.kind {
            ErrorKind::NotMp4 => f.write_str("not an MP4 or QuickTime file"),
            ErrorKind::BadAtom => f.write_str("no valid atom here"),
            ErrorKind::OpenSize(code) => write!(f, "{code} may not leave its size open"),
            ErrorKind::Overrun(code) => write!(f, "{code} runs past the end of its parent"),
            ErrorKind::Truncated => f.write_str("the input ends inside an atom"),
            ErrorKind::TooLarge(code) => write!(f, "{code} is too large to hold in memory"),
            ErrorKind::TooManyTracks => f.write_str("too many tracks"),
            ErrorKind::Missing(code) => write!(f, "{code} is missing"),
            ErrorKind::Duplicate(code) => write!(f, "{code} repeats what another atom says"),
            ErrorKind::BadValue(code) => write!(f, "{code} has a value it may not have"),
            ErrorKind::UnknownTrack(id) => write!(f, "no track has ID {id}"),
            ErrorKind::Samples {
                table: Code::DREF,
                from,
            } => write!(f, "the samples after the first {from} are in another file"),
            ErrorKind::Samples { table, from } => {
                write!(f, "{table} is no use after the first {from} samples")
            }
            ErrorKind::Surplus(code) => {
                write!(f, "{code} describes more samples than there are sizes for")
            }
        }
    }
}

impl error::Error for Error {}
