//! A file and the part of it that is in memory.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

use crate::ErrorKind;

/// Bytes to read at once. More than a header needs, so that most need no read of their own.
const CHUNK: u64 = 16 << 10;

/// The file that a container's reader is given bytes of.
pub(crate) struct Input {
    file: File,

    /// Size of the file when it was opened.
    pub(crate) len: u64,

    /// Offset of `bytes`.
    pub(crate) at: u64,

    /// The part that was read last.
    pub(crate) bytes: Vec<u8>,
}

impl Input {
    /// Opens a file and reads its start.
    pub(crate) fn open(path: &Path) -> Result<Self, ErrorKind> {
        // Asked first, because opening a pipe waits until something writes to it.
        if !fs::metadata(path)?.is_file() {
            return Err(ErrorKind::NotAFile);
        }
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        if len == 0 {
            return Err(ErrorKind::Empty);
        }
        let mut input = Self {
            file,
            len,
            at: 0,
            bytes: Vec::new(),
        };
        input.fetch(0..len.min(CHUNK))?;
        Ok(input)
    }

    /// Reads at least `range`, which is within the file.
    pub(crate) fn fetch(&mut self, range: Range<u64>) -> io::Result<()> {
        self.bytes.clear();
        self.at = self.file.seek(SeekFrom::Start(range.start))?;
        let needed = range.end - range.start;
        let wanted = Read::by_ref(&mut self.file).take(needed.max(CHUNK));
        let read = { wanted }.read_to_end(&mut self.bytes)?;
        if (read as u64) < needed {
            let kind = io::ErrorKind::UnexpectedEof;
            return Err(io::Error::new(
                kind,
                "it got shorter while it was being read",
            ));
        }
        Ok(())
    }
}
