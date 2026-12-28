//! Goes through the input and decides which repetitions to use.

use alloc::vec::Vec;
use core::convert::Infallible;

use super::WINDOW;
use super::block::{Block, MOST_STORED, store};
use super::finder::{Finder, LONGEST, Repetition, SHORTEST};
use super::writer::Writer;
use crate::{Compressor, Flush, Progress};

/// How many bytes have to follow a place before it is looked at, so that the result does not depend on how the input
/// was split.
const AHEAD: usize = LONGEST + SHORTEST;

/// How many bytes are kept before the current place: all that a block can need which is not compressed.
const KEPT: usize = 2 * WINDOW;

/// The most bytes that are held at once.
const HELD: usize = 4 * WINDOW;

/// A repetition of this length is used without looking whether one starts a byte later that is longer.
const LONG: usize = 16;

/// Makes a DEFLATE stream.
///
/// The result does not depend on how the input was split, only on where it was flushed. An encoder needs about half a
/// megabyte of memory.
///
/// ```
/// use compression::deflate::{Decoder, Encoder};
/// use compression::{Compressor, Decompressor, Flush};
///
/// let mut encoder = Encoder::new();
/// let mut stream = Vec::new();
/// encoder.compress(b"to be or ", &mut stream, Flush::None)?;
/// encoder.compress(b"not to be", &mut stream, Flush::Finish)?;
///
/// let mut text = Vec::new();
/// Decoder::new(100).decompress(&stream, &mut text, Flush::Finish)?;
/// assert_eq!(text, b"to be or not to be");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug)]
pub struct Encoder {
    /// The input that was not looked at yet, and what comes before it.
    bytes: Vec<u8>,

    /// The next place to look at.
    at: usize,

    /// What becomes of the byte before `at`.
    before: Before,

    /// Where sequences of bytes were.
    finder: Finder,

    /// What was not written yet.
    block: Block,

    /// Bits that do not fill a byte yet.
    writer: Writer,

    /// Whether the last block was written.
    is_finished: bool,
}

/// What becomes of the byte before the current place.
#[derive(Clone, Copy, Debug)]
enum Before {
    /// It is in a block.
    Used,

    /// No repetition starts there, so it will be used as it is.
    Alone,

    /// This one starts there. It is only used if none starts at the current place that is longer.
    Repetition(Repetition),
}

impl Encoder {
    /// An encoder at the start of a stream.
    #[must_use]
    pub fn new() -> Self {
        Self {
            bytes: Vec::with_capacity(HELD),
            at: 0,
            before: Before::Used,
            finder: Finder::new(),
            block: Block::new(),
            writer: Writer::new(),
            is_finished: false,
        }
    }

    /// A whole stream for these bytes.
    #[must_use]
    pub fn encode(bytes: &[u8]) -> Vec<u8> {
        let mut stream = Vec::new();
        let Ok(_) = Self::new().compress(bytes, &mut stream, Flush::Finish);
        stream
    }

    /// Looks at all places before `end`.
    fn run(&mut self, end: usize, output: &mut Vec<u8>) {
        while self.at < end {
            let first = self.finder.add(&self.bytes, self.at);
            let known = match self.before {
                Before::Repetition(known) => known.length,
                Before::Alone | Before::Used => 0,
            };
            let found = self.finder.find(&self.bytes, self.at, first, known);
            match (self.before, found) {
                (Before::Repetition(known), None) => self.repeat(self.at - 1, known),
                (_, Some(found)) if found.length >= LONG => {
                    self.settle();
                    self.repeat(self.at, found);
                }
                (_, found) => {
                    self.settle();
                    self.before = found.map_or(Before::Alone, Before::Repetition);
                    self.at += 1;
                }
            }
            if self.block.is_full() {
                self.write(false, output);
            }
        }
    }

    /// Uses the byte before the current place as it is, unless it is in a block.
    fn settle(&mut self) {
        if !matches!(self.before, Before::Used) {
            self.block.add_byte(self.bytes[self.at - 1]);
            self.before = Before::Used;
        }
    }

    /// Uses a repetition that starts at `start`, and goes to its end.
    fn repeat(&mut self, start: usize, repetition: Repetition) {
        self.before = Before::Used;
        self.block.add(repetition);
        let end = start + repetition.length;
        for at in self.at + 1..end {
            self.finder.add(&self.bytes, at);
        }
        self.at = end;
    }

    /// Writes the block.
    fn write(&mut self, is_last: bool, output: &mut Vec<u8>) {
        let end = self.at - usize::from(!matches!(self.before, Before::Used));
        let length = self.block.len();
        let bytes = (length <= MOST_STORED).then(|| &self.bytes[end - length..end]);
        self.block.write(is_last, bytes, &mut self.writer, output);
    }

    /// Drops bytes that are not needed any more.
    fn forget(&mut self) {
        let count = self.at.saturating_sub(KEPT) / WINDOW * WINDOW;
        if count > 0 {
            self.bytes.drain(..count);
            self.at -= count;
            self.finder.drop_first(count);
        }
    }
}

impl Default for Encoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Compressor for Encoder {
    type Error = Infallible;

    /// Consumes all of `input`, except after the end of the stream, where nothing is consumed or appended until
    /// [`Compressor::reset`].
    ///
    /// Without a flush, output comes in blocks, and each can stand for a lot of input. [`Flush::Sync`] writes everything
    /// so far, and an empty block that ends at a byte. Often used, it makes the stream longer.
    fn compress(
        &mut self,
        input: &[u8],
        output: &mut Vec<u8>,
        flush: Flush,
    ) -> Result<Progress, Infallible> {
        if self.is_finished {
            return Ok(Progress::default());
        }
        let start = output.len();
        let mut rest = input;
        while !rest.is_empty() {
            self.forget();
            let (part, more) = rest.split_at(rest.len().min(HELD - self.bytes.len()));
            self.bytes.extend_from_slice(part);
            rest = more;
            self.run(self.bytes.len().saturating_sub(AHEAD), output);
        }
        if flush != Flush::None {
            self.run(self.bytes.len(), output);
            self.settle();
        }
        match flush {
            Flush::None => {}
            Flush::Sync => {
                if !self.block.is_empty() {
                    self.write(false, output);
                }
                store(false, &[], &mut self.writer, output);
            }
            Flush::Finish => {
                self.write(true, output);
                self.writer.align(output);
                self.is_finished = true;
            }
        }
        Ok(Progress {
            consumed: input.len(),
            produced: output.len() - start,
        })
    }

    fn reset(&mut self) {
        *self = Self::new();
    }
}

#[cfg(test)]
mod tests {
    use super::super::block::MOST;
    use super::*;

    /// Neither the input nor a block ever outgrows its first memory.
    #[test]
    fn memory_has_a_limit() {
        // Without repetitions, there are as many items as there can be.
        let mut state = 1_u32;
        let bytes: Vec<u8> = (0..1 << 20)
            .map(|_| {
                state = state.wrapping_mul(0x9e37_79b1).wrapping_add(1);
                state.to_le_bytes()[3]
            })
            .collect();
        for size in [1000, bytes.len()] {
            let mut encoder = Encoder::new();
            let mut output = Vec::new();
            for part in bytes.chunks(size) {
                let Ok(_) = encoder.compress(part, &mut output, Flush::None);
                assert_eq!(encoder.bytes.capacity(), HELD);
                assert_eq!(encoder.block.capacity(), MOST);
            }
        }
    }
}
