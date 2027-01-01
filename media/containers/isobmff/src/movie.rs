//! What holds for the whole file.

use alloc::vec::Vec;

use media_types::Clock;

use crate::field::{Field, words};
use crate::layout::MovieHeader;
use crate::{Atom, Code, Error};

/// Which specifications the file says it follows.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileType {
    /// The one that fits it best.
    pub major: Code,

    /// Version of that one, for information only.
    pub minor: u32,

    /// Every one that a reader can treat it as.
    pub compatible: Vec<Code>,

    /// Where this is.
    pub atom: Atom,
}

impl FileType {
    pub(crate) fn read(ftyp: &Field<'_>) -> Result<Self, Error> {
        let (codes, _) = ftyp.bytes.as_chunks();
        let [major, minor, compatible @ ..] = codes else {
            return Err(ftyp.bad());
        };
        Ok(Self {
            major: Code(*major),
            minor: u32::from_be_bytes(*minor),
            compatible: compatible.iter().copied().map(Code).collect(),
            atom: ftyp.atom.clone(),
        })
    }
}

/// Facts about the whole movie.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Movie {
    /// Clock that `duration` and the lengths of edits are counted in. Tracks have their own.
    pub clock: Clock,

    /// Duration of the longest track, if the file gives it. Fragments may not be counted.
    pub duration: Option<u64>,

    /// Total duration declared by `mehd` in movie ticks, including fragments.
    /// Independent of the `mvhd` duration, which can be zero in the same file.
    pub fragment_duration: Option<u64>,

    /// How to place the whole picture. Row by row, the first two columns in 65,536ths and the
    /// third in 2^30ths.
    pub matrix: [i32; 9],

    /// Whether samples may also come in fragments.
    pub fragmented: bool,

    /// The `moov` atom.
    pub atom: Atom,
}

impl Movie {
    pub(crate) fn read(mvhd: &Field<'_>, moov: Atom, fragmented: bool) -> Result<Self, Error> {
        let header = mvhd.layout(MovieHeader::decode_prefix)?;
        Ok(Self {
            clock: mvhd.clock(header.timescale)?,
            duration: header.duration.known(),
            fragment_duration: None,
            matrix: matrix(&header.matrix),
            fragmented,
            atom: moov,
        })
    }
}

/// The numbers in a stored matrix.
pub(crate) fn matrix(stored: &[u8; 36]) -> [i32; 9] {
    words(stored).map(u32::cast_signed)
}
