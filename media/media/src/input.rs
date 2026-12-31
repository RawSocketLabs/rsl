//! A file and the part of it that is in memory.

use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;

use media_types::Payload;

use crate::ErrorKind;
use crate::origin::Reading;
use crate::output::Output;

/// Bytes to read at once to open a file. More than a header needs, so that most need no read of their own.
const CHUNK: u64 = 16 << 10;

/// The file that a container's reader is given bytes of.
pub(crate) struct Input<'a> {
    file: Reading,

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

impl<'a> Input<'a> {
    /// Maximum stored bytes read into memory for a video frame or its block additions.
    pub(crate) const LARGEST_FRAME: u64 = 256 << 20;

    /// Reads the start of a file of `len` bytes.
    pub(crate) fn start(file: Reading, len: u64) -> Result<Self, ErrorKind> {
        if len == 0 {
            return Err(ErrorKind::Empty);
        }
        let mut input = Self::new(file, len, CHUNK);
        input.fetch(0..len.min(CHUNK))?;
        Ok(input)
    }

    /// A file of `len` bytes, of which none is in memory yet.
    pub(crate) const fn new(file: Reading, len: u64, chunk: u64) -> Self {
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
    pub(crate) fn planned(output: &'a Output, source: Reading) -> io::Result<Self> {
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

    /// The first `most` bytes of a packet that is within the file, or all of it if it has fewer.
    pub(crate) fn start_of(&mut self, packet: &Payload, most: u64) -> io::Result<Vec<u8>> {
        let mut start = Vec::new();
        for piece in packet.ranges() {
            let left = most - start.len() as u64;
            if left == 0 {
                break;
            }
            let end = piece.end.min(piece.start.saturating_add(left));
            start.extend_from_slice(self.get(piece.start..end)?);
        }
        Ok(start)
    }

    /// What is in memory from `at` on.
    pub(crate) fn after(&self, at: u64) -> &[u8] {
        let start = usize::try_from(at.saturating_sub(self.at)).unwrap_or(usize::MAX);
        self.bytes.get(start..).unwrap_or_default()
    }

    /// What it reads from.
    pub(crate) const fn reading(&self) -> &Reading {
        &self.file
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
