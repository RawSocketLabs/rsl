//! A file and the part of it that is in memory.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;
use std::time::SystemTime;

use crate::ErrorKind;
use crate::output::Output;

/// Bytes to read at once to open a file. More than a header needs, so that most need no read of their own.
const CHUNK: u64 = 16 << 10;

/// The file that a container's reader is given bytes of.
pub(crate) struct Input<'a> {
    file: File,

    /// The file to read if it is not written yet. `file` is then the source of what it copies.
    planned: Option<&'a Output>,

    /// Fewest bytes to read at once.
    chunk: u64,

    /// Size of the file when it was opened.
    pub(crate) len: u64,

    /// Offset of `bytes`.
    pub(crate) at: u64,

    /// The part that was read last.
    pub(crate) bytes: Vec<u8>,
}

/// What tells whether a file is still the same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub(crate) len: u64,

    /// `None` on systems that do not know.
    modified: Option<SystemTime>,
}

impl Stamp {
    pub(crate) fn of(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }
}

impl<'a> Input<'a> {
    /// Opens a file and reads its start.
    pub(crate) fn open(path: &Path) -> Result<(Self, Stamp), ErrorKind> {
        // Asked first, because opening a pipe waits until something writes to it.
        if !fs::metadata(path)?.is_file() {
            return Err(ErrorKind::NotAFile);
        }
        let file = File::open(path)?;
        let stamp = Stamp::of(&file)?;
        let len = stamp.len;
        if len == 0 {
            return Err(ErrorKind::Empty);
        }
        let mut input = Self::new(file, len, CHUNK);
        input.fetch(0..len.min(CHUNK))?;
        Ok((input, stamp))
    }

    /// A file of `len` bytes, of which none is in memory yet.
    pub(crate) const fn new(file: File, len: u64, chunk: u64) -> Self {
        Self {
            file,
            planned: None,
            chunk,
            len,
            at: 0,
            bytes: Vec::new(),
        }
    }

    /// Reads the start of a file that is not written yet, given the source of what it copies.
    pub(crate) fn planned(output: &'a Output, source: File) -> io::Result<Self> {
        let mut input = Self {
            planned: Some(output),
            ..Self::new(source, output.len, CHUNK)
        };
        input.fetch(0..output.len.min(CHUNK))?;
        Ok(input)
    }

    /// The bytes in `range`, which is within the file.
    pub(crate) fn get(&mut self, range: Range<u64>) -> io::Result<&[u8]> {
        if range.start < self.at || range.end > self.at + self.bytes.len() as u64 {
            self.fetch(range.clone())?;
        }
        let index = |at: u64| usize::try_from(at - self.at).expect("it is in memory");
        Ok(&self.bytes[index(range.start)..index(range.end)])
    }

    /// Reads at least `range`, which is within the file.
    pub(crate) fn fetch(&mut self, range: Range<u64>) -> io::Result<()> {
        let needed = range.end - range.start;
        let wanted = needed.max(self.chunk);
        self.bytes.clear();
        self.at = range.start;
        if let Some(planned) = self.planned {
            let wanted = range.start..range.start.saturating_add(wanted);
            planned.read(&wanted, &mut self.file, &mut self.bytes)?;
        } else {
            self.file.seek(SeekFrom::Start(range.start))?;
            let wanted = Read::by_ref(&mut self.file).take(wanted);
            { wanted }.read_to_end(&mut self.bytes)?;
        }
        if (self.bytes.len() as u64) < needed {
            let kind = io::ErrorKind::UnexpectedEof;
            return Err(io::Error::new(
                kind,
                "it got shorter while it was being read",
            ));
        }
        Ok(())
    }
}
