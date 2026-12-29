//! Turns the compressed bytes of an image into its rows: sections 9 and 10.

use alloc::vec::Vec;

use compression::{Decompressor, Flush, zlib};

use super::Error;
use super::chunk::Chunk;
use crate::filter::Filter;

/// About how many bytes are decompressed at once.
const PART: usize = 1 << 16;

/// How many bytes more than the rows have are decompressed to get to the checksum. A small file can have a thousand times
/// its size of them, so an image with even more is damaged.
const EXTRA: usize = 1 << 20;

/// The rows of an image, as far as they are not read yet.
#[derive(Debug)]
pub(super) struct Lines<'a> {
    /// Decompresses them.
    stream: zlib::Decoder,

    /// What is left of the current chunk.
    input: &'a [u8],

    /// The file after that.
    rest: &'a [u8],

    /// What was decompressed.
    bytes: Vec<u8>,

    /// How much of that was read.
    used: usize,

    /// The row above the next one, or zeros before the first one.
    above: Vec<u8>,

    /// Whether something is wrong with the bytes that the rows come from, even if they could be read.
    pub(super) is_damaged: bool,
}

impl<'a> Lines<'a> {
    /// Those that start in this chunk, with the file after it.
    pub(super) fn new(first: &Chunk<'a>, rest: &'a [u8]) -> Self {
        Self {
            stream: zlib::Decoder::new(PART),
            input: first.data,
            rest,
            bytes: Vec::new(),
            used: 0,
            above: Vec::new(),
            is_damaged: first.is_wrong(),
        }
    }

    /// Takes the memory for rows of up to `size` bytes, so that no more is needed later.
    pub(super) fn reserve(&mut self, size: usize) -> Result<(), Error> {
        // A row is only decompressed further as long as it isn't all there, with its filter.
        let most = size.checked_add(1 + PART).ok_or(Error::Memory)?;
        self.bytes.try_reserve_exact(most)?;
        self.above.try_reserve_exact(size)?;
        Ok(())
    }

    /// Starts another pass, which has no row above its first one.
    pub(super) fn start_pass(&mut self) {
        self.above.clear();
    }

    /// The next row, which has `size` bytes, no more than there is [memory](Self::reserve) for. Those of `step` bytes before each one are what filters compare it with.
    pub(super) fn next(&mut self, size: usize, step: usize) -> Result<&[u8], Error> {
        // The first byte says how it is filtered.
        while self.bytes.len() - self.used <= size {
            self.decompress()?;
        }
        let (row, _) = self.bytes[self.used..].split_at_mut(size + 1);
        self.used += row.len();
        let (&mut filter, row) = row.split_first_mut().ok_or(Error::Damaged)?;
        let filter = Filter::numbered(filter).ok_or(Error::Damaged)?;
        self.above.resize(size, 0);
        filter.undo(row, &self.above, step);
        self.above.copy_from_slice(row);
        Ok(row)
    }

    /// Decompresses a bit more. It is an error if there is nothing.
    fn decompress(&mut self) -> Result<(), Error> {
        self.bytes.drain(..self.used);
        self.used = 0;
        let start = self.bytes.len();
        loop {
            // Some can still come without more input.
            let result = self
                .stream
                .decompress(self.input, &mut self.bytes, Flush::None);
            // What comes before a fault is there, and the next call fails again.
            if self.bytes.len() > start {
                self.input = result.map_or(&[], |progress| &self.input[progress.consumed..]);
                return Ok(());
            }
            if result.is_err() || self.stream.is_finished() {
                return Err(Error::Damaged);
            }
            self.input = self.next_part()?;
        }
    }

    /// The data of the next chunk of the image. All of them follow each other: section 5.6.
    fn next_part(&mut self) -> Result<&'a [u8], Error> {
        let mut after = self.rest;
        let chunk = Chunk::next(&mut after)?.ok_or(Error::Short)?;
        if chunk.kind != *b"IDAT" {
            return Err(Error::Damaged);
        }
        self.rest = after;
        self.is_damaged |= chunk.is_wrong();
        Ok(chunk.data)
    }

    /// Looks at what comes after the last row, and returns the file after that. It doesn't matter if the end is missing,
    /// or if there is a bit more, but the checksum of all that was compressed may not be wrong.
    pub(super) fn end(mut self) -> (&'a [u8], bool) {
        let mut extra = 0;
        while !self.stream.is_finished() {
            self.bytes.clear();
            let result = self
                .stream
                .decompress(self.input, &mut self.bytes, Flush::None);
            let Ok(progress) = result else {
                self.is_damaged = true;
                break;
            };
            self.input = &self.input[progress.consumed..];
            extra += progress.produced;
            if extra > EXTRA {
                self.is_damaged = true;
                break;
            }
            if progress.produced == 0 && !self.stream.is_finished() {
                let Ok(input) = self.next_part() else {
                    break;
                };
                self.input = input;
            }
        }
        (self.rest, self.is_damaged)
    }
}
