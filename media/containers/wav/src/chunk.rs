//! Chunks: a four-character code, a size and contents.

use core::fmt;
use core::ops::Range;

/// The name of a chunk.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Code(pub [u8; 4]);

impl Code {
    /// `fmt `: what the samples are.
    pub const FMT: Self = Self(*b"fmt ");

    /// `data`: the samples.
    pub const DATA: Self = Self(*b"data");

    /// `ds64`: sizes that take more than 32 bits.
    pub const DS64: Self = Self(*b"ds64");

    /// `LIST`: other chunks, most often title, author and the like.
    pub const LIST: Self = Self(*b"LIST");

    /// Whether it can be the name of a chunk. If not, there is none.
    pub(crate) fn is_printable(self) -> bool {
        self.0.iter().all(|byte| (b' '..=b'~').contains(byte))
    }

    /// Whether chunks of this name only take up space, such as that for a `ds64` chunk that may be needed later.
    #[must_use]
    pub const fn is_filler(self) -> bool {
        matches!(&self.0, b"JUNK" | b"junk" | b"PAD " | b"FLLR")
    }
}

impl fmt::Display for Code {
    /// Without the spaces at its end. Bytes that are not printable ASCII come out as `\xNN`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.trim_ascii_end().escape_ascii())
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Code({})", self.0.escape_ascii())
    }
}

/// What a file starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Signature {
    /// `RIFF`: a plain WAV file.
    Riff,

    /// `RF64`: the same with sizes of 64 bits (EBU Tech 3306).
    Rf64,

    /// `BW64`: the successor of RF64 (ITU-R BS.2088).
    Bw64,
}

/// A chunk that the [`Reader`](crate::Reader) only passes by.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Chunk {
    /// Offset of its first byte, where the code starts.
    pub at: u64,

    /// Its name.
    pub code: Code,

    /// Its contents.
    pub body: Range<u64>,
}

/// The chunk with the samples.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DataChunk {
    /// Offset of its first byte, where the code starts.
    pub at: u64,

    /// The samples. They always end within the file, but not always with a whole sample of every channel.
    pub body: Range<u64>,

    /// How many bytes the file says there are.
    ///
    /// ffmpeg counts what comes after the samples too if it states this in 64 bits. The number of samples, which is next
    /// to it, says better then, so this is what that comes to.
    pub stated: u64,

    /// How that goes with `body`.
    pub length: DataLength,
}

/// How the size that a file states for its samples goes with the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DataLength {
    /// There are as many bytes as it says.
    Stated,

    /// It does not say how many there are, as the program that made it could not go back to fill that in. The file came
    /// out of a pipe, or the recording was cut off. All up to the end of the file counts as samples then.
    Open,

    /// There are 4 GiB more than it says, or a multiple of that. The size did not fit into 32 bits.
    Wrapped,

    /// The file ends before all of them.
    Short {
        /// How many bytes are missing.
        missing: u64,
    },
}
