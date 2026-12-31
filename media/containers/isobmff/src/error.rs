//! Why a file could not be read, and where, or why one can't be written.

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

/// Why a new file can't be written.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteError {
    /// The source is damaged where it has to be copied.
    Damaged(Error),

    /// The bytes given are not this atom, or not as long as the one of the source.
    NotThis(Code),

    /// A file must have at least one of these, and none was given.
    Missing(Code),

    /// A new track can't say this: the atom has no room for the value, or it would come to mean another one.
    Unstorable(Code),

    /// Two tracks have this ID, by which the file tells them apart.
    DuplicateTrack(u32),

    /// No track has this index.
    UnknownTrack(u32),

    /// The track has no entry with this index.
    UnknownSetup(u32),

    /// The sample description refers to another file.
    External,

    /// The track is encrypted. What decrypts it is not copied yet.
    Packed,

    /// The track's samples come in groups that have a size only together, as in old `QuickTime` sound.
    /// These are not copied yet.
    Grouped,

    /// The packet lacks its duration, or its time of decoding or presentation.
    Untimed,

    /// The packet has output to discard, which is up to an edit in MP4.
    Discard,

    /// The packet decodes before the last sample that was added starts. A packet of uncompressed sound has
    /// many samples. Or it starts a fragment, and ends before the last one does or is uncompressed sound that
    /// starts before that.
    Backwards,

    /// The packet does not start when the last one ended. Only for sound and video can that one be made to
    /// last longer or shorter; in a track of text it would stay up.
    Gap,

    /// A time does not fit in the bits that MP4 has for it.
    TimeRange,

    /// The packet is uncompressed sound that is not a whole number of samples, all of which last as long,
    /// or is not presented when it decodes.
    UnevenSound,

    /// An edit is [`Scaled`](media_types::Edit::Scaled), and starts before the first packet, has no length, or has a
    /// rate of 0 or 65,536, which other edits are for.
    ///
    /// In a file with fragments: the track has more than one edit that plays, or others than those that play and
    /// an empty one before them. Or its first fragment has ended, and a packet starts before what is to be shown.
    Edit,

    /// The first video sample of a streaming presentation is not a sync sample.
    NonSync,

    /// No movie clock can count every edit and, for streaming, every track tick exactly.
    Clock,

    /// This would be too large.
    TooLarge(Code),

    /// There are more of these than a reader takes.
    TooMany(Code),
}

impl From<Error> for WriteError {
    fn from(error: Error) -> Self {
        Self::Damaged(error)
    }
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Damaged(_) => f.write_str("the source is damaged"),
            Self::NotThis(code) => write!(f, "the bytes are not the {code} they should be"),
            Self::Missing(code) => write!(f, "a file needs at least one {code}"),
            Self::Unstorable(code) => write!(f, "{code} can't store what it should say"),
            Self::DuplicateTrack(id) => write!(f, "two tracks have ID {id}"),
            Self::UnknownTrack(index) => write!(f, "there is no track {index}"),
            Self::UnknownSetup(index) => write!(f, "the track has no entry {index}"),
            Self::External => f.write_str("the sample description refers to another file"),
            Self::Packed => f.write_str("encrypted tracks can't be copied"),
            Self::Grouped => f.write_str("sound in groups of samples can't be copied"),
            Self::Untimed => f.write_str("the packet lacks a time or its duration"),
            Self::Discard => f.write_str("the packet has output to discard, which takes an edit"),
            Self::Backwards => f.write_str("the packet decodes before the last sample"),
            Self::Gap => f.write_str("the packet does not start when the last one ended"),
            Self::TimeRange => f.write_str("a time is too large for MP4"),
            Self::UnevenSound => {
                f.write_str("the uncompressed sound does not divide into equal samples")
            }
            Self::Edit => f.write_str("an edit can't be stated for these packets"),
            Self::NonSync => f.write_str("the first video sample is not a sync sample"),
            Self::Clock => {
                f.write_str("no movie clock can count the required times in whole ticks")
            }
            Self::TooLarge(code) => write!(f, "{code} would be too large"),
            Self::TooMany(code) => write!(f, "there are too many of {code}"),
        }
    }
}

impl error::Error for WriteError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Damaged(fault) => Some(fault),
            _ => None,
        }
    }
}
