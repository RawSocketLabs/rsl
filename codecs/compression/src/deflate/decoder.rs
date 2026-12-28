//! Goes through a stream block by block. All that is known between two calls is in [`Decoder`].

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::mem;
use core::ops::{BitAnd, BitXor, Shr};

use super::bits::{Bits, Input};
use super::code::{Code, Gaps};
use super::{Error, WINDOW};
use crate::{Decompressor, Flush, Progress};

/// The shortest repetition of each symbol from 257 on.
const LENGTHS: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];

/// How many bits are added to each of [`LENGTHS`].
const LENGTH_BITS: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];

/// The shortest distance of each symbol.
const DISTANCES: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];

/// How many bits are added to each of [`DISTANCES`].
const DISTANCE_BITS: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// The symbols of the code for lengths, in the order in which a block gives their own.
const ORDER: [u8; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// The symbol that ends a block.
const END: usize = 256;

/// Decodes a DEFLATE stream.
///
/// It needs less than 100 KB of memory. Once a call fails, all later ones do with the same error, until
/// [`Decompressor::reset`]. What came before the fault is in the output.
#[derive(Clone, Debug)]
pub struct Decoder {
    /// The most bytes to append in one call.
    most: usize,

    /// What comes next.
    state: State,

    /// Whether this is the last block.
    is_last: bool,

    /// Input that was taken and not used yet.
    bits: Bits,

    /// The end of the output of earlier calls: all of it, or at least [`WINDOW`] bytes.
    window: Vec<u8>,

    /// A repetition that did not fit into the output of the last call.
    left: Option<Repetition>,

    /// The codes that a block need not describe, once there was such a block. A block can have 10 bits, so making them
    /// for each would let a small stream take a long time.
    fixed: Option<Box<Codes>>,
}

/// What comes next in the stream.
#[derive(Clone, Debug)]
enum State {
    /// A block.
    Block,

    /// The length of a block that is not compressed.
    StoredLength,

    /// This many bytes as they are.
    Stored(usize),

    /// How many symbols the codes of a block have.
    Counts,

    /// The code for the lengths of the codes of a block.
    Sizes(Counts),

    /// The lengths of the codes of a block.
    Lengths(Counts, Box<Code>),

    /// Compressed bytes, with codes from the stream.
    Symbols(Box<Codes>),

    /// Compressed bytes, with the codes that a block need not describe.
    Fixed,

    /// Nothing.
    End,

    /// Something that is no stream.
    Failed(Error),
}

/// What a block says of its codes before it gives them.
#[derive(Clone, Debug, Default)]
struct Counts {
    /// How many symbols there are for bytes and lengths.
    literals: usize,

    /// How many symbols there are for distances.
    distances: usize,

    /// How many lengths are given for the code of lengths.
    sizes: usize,

    /// The lengths that are known already.
    known: Vec<u8>,
}

/// The codes of a block.
#[derive(Clone, Debug)]
struct Codes {
    /// For bytes, the end of the block and the lengths of repetitions.
    literals: Code,

    /// For their distances.
    distances: Code,
}

/// Bytes that are the same as earlier ones.
#[derive(Clone, Copy, Debug)]
struct Repetition {
    /// How many.
    length: usize,

    /// How far before them the earlier ones are.
    distance: usize,
}

/// How a step went that did not fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// Another one can follow.
    Done,

    /// It needs more input.
    Short,

    /// There is no room for its output.
    Full,
}

/// Where the output of one call goes.
struct Output<'a> {
    /// The end of the output of earlier calls.
    window: &'a [u8],

    /// Where to append.
    bytes: &'a mut Vec<u8>,

    /// How long `bytes` was before the call.
    start: usize,

    /// How long it can get.
    end: usize,
}

impl Decoder {
    /// A decoder at the start of a stream. Each call appends at most `most` bytes, or one if that is 0.
    ///
    /// A stream can stand for a thousand times as many bytes as it has. Where the caller knows how long the output
    /// should be, that is the best limit. If a call appends as many as it may, there can be more: call again with the
    /// input that was not consumed, even if that is none.
    #[must_use]
    pub const fn new(most: usize) -> Self {
        Self {
            most: if most == 0 { 1 } else { most },
            state: State::Block,
            is_last: false,
            bits: Bits::new(),
            window: Vec::new(),
            left: None,
            fixed: None,
        }
    }

    /// Goes on until the stream is over, or something is missing for the next step.
    fn run(&mut self, input: &mut Input<'_>, output: &mut Output<'_>) -> Result<Step, Error> {
        loop {
            if let Some(repetition) = self.left.take() {
                self.left = output.repeat(repetition);
                if self.left.is_some() {
                    return Ok(Step::Full);
                }
            }
            self.bits.fill(input);
            let step = match &mut self.state {
                State::Block => self.block()?,
                State::StoredLength => self.stored_length()?,
                State::Stored(left) => {
                    self.bits.give_back(input);
                    let step = output.store(input, left);
                    if step == Step::Done {
                        self.state = State::after_block(self.is_last);
                    }
                    step
                }
                State::Counts => self.counts()?,
                State::Sizes(counts) => {
                    let Some(code) = counts.code(&mut self.bits, input)? else {
                        return Ok(Step::Short);
                    };
                    self.state = State::Lengths(mem::take(counts), Box::new(code));
                    Step::Done
                }
                State::Lengths(counts, code) => {
                    let Some(codes) = counts.codes(code, &mut self.bits, input)? else {
                        return Ok(Step::Short);
                    };
                    self.state = State::Symbols(Box::new(codes));
                    Step::Done
                }
                state @ (State::Symbols(_) | State::Fixed) => {
                    let codes = match (state, &mut self.fixed) {
                        (State::Symbols(codes), _) | (_, Some(codes)) => codes,
                        (_, fixed) => fixed.insert(Box::new(Codes::fixed()?)),
                    };
                    let step = codes.decode(&mut self.bits, input, output, &mut self.left)?;
                    if step == Step::Done {
                        self.state = State::after_block(self.is_last);
                    }
                    step
                }
                State::End => return Ok(Step::Done),
                State::Failed(error) => return Err(*error),
            };
            if step != Step::Done {
                return Ok(step);
            }
        }
    }

    /// Reads the head of a block.
    fn block(&mut self) -> Result<Step, Error> {
        let Some(head) = self.bits.take(3) else {
            return Ok(Step::Short);
        };
        self.is_last = head.bitand(1) == 1;
        self.state = match head.shr(1_u32) {
            0 => {
                self.bits.align();
                State::StoredLength
            }
            1 => State::Fixed,
            2 => State::Counts,
            _ => return Err(Error::BlockType),
        };
        Ok(Step::Done)
    }

    /// Reads how long a block is that is not compressed.
    fn stored_length(&mut self) -> Result<Step, Error> {
        let Some(lengths) = self.bits.take(32) else {
            return Ok(Step::Short);
        };
        let length = lengths.bitand(0xffff);
        if length.bitxor(0xffff) != lengths.shr(16_u32) {
            return Err(Error::StoredLength);
        }
        self.state = State::Stored(length as usize);
        Ok(Step::Done)
    }

    /// Reads how many symbols the codes of a block have.
    fn counts(&mut self) -> Result<Step, Error> {
        let Some(counts) = self.bits.take(14) else {
            return Ok(Step::Short);
        };
        let literals = counts.bitand(31) as usize + 257;
        let distances = counts.shr(5_u32).bitand(31) as usize + 1;
        if literals > END + 1 + LENGTHS.len() || distances > DISTANCES.len() {
            return Err(Error::TooManySymbols);
        }
        self.state = State::Sizes(Counts {
            literals,
            distances,
            sizes: counts.shr(10_u32) as usize + 4,
            known: Vec::new(),
        });
        Ok(Step::Done)
    }

    /// Keeps the end of what a call appended for later repetitions.
    fn remember(&mut self, new: &[u8]) {
        if let Some((_, end)) = new.split_last_chunk::<WINDOW>() {
            self.window.clear();
            self.window.extend_from_slice(end);
            return;
        }
        // Moving it only when it is twice as long as needed makes many short calls cheap.
        if self.window.len() + new.len() > WINDOW {
            let most = 2 * WINDOW;
            self.window
                .reserve_exact(most.saturating_sub(self.window.len()));
        }
        if self.window.len() + new.len() > 2 * WINDOW {
            let old = self.window.len().saturating_sub(WINDOW);
            self.window.drain(..old);
        }
        self.window.extend_from_slice(new);
    }
}

impl Decompressor for Decoder {
    type Error = Error;

    /// Consumes `input` until it is used up, the stream is over or no more can be appended.
    ///
    /// With [`Flush::Finish`] the stream has to end in it. The other two are the same here, as everything that can be
    /// decoded always is.
    fn decompress(
        &mut self,
        input: &[u8],
        output: &mut Vec<u8>,
        flush: Flush,
    ) -> Result<Progress, Error> {
        let start = output.len();
        let mut input = Input {
            bytes: input,
            at: 0,
        };
        let window = mem::take(&mut self.window);
        let mut new = Output {
            window: &window,
            end: start.saturating_add(self.most),
            bytes: output,
            start,
        };
        let result = self.run(&mut input, &mut new);
        self.window = window;
        self.remember(&output[start..]);
        let result = match result {
            Ok(Step::Short) if flush == Flush::Finish => Err(Error::Truncated),
            result => result,
        };
        match result {
            // The input is used up.
            Ok(Step::Short) => {}
            Ok(Step::Done | Step::Full) => self.bits.give_back(&mut input),
            Err(error) => {
                self.state = State::Failed(error);
                return Err(error);
            }
        }
        Ok(Progress {
            consumed: input.at,
            produced: output.len() - start,
        })
    }

    fn is_finished(&self) -> bool {
        matches!(self.state, State::End)
    }

    fn reset(&mut self) {
        *self = Self::new(self.most);
    }
}

impl State {
    /// What comes after a block.
    const fn after_block(is_last: bool) -> Self {
        if is_last { Self::End } else { Self::Block }
    }
}

impl Counts {
    /// Reads the code for the lengths of the codes. `None` if more input is needed.
    fn code(&mut self, bits: &mut Bits, input: &mut Input<'_>) -> Result<Option<Code>, Error> {
        while self.known.len() < self.sizes {
            bits.fill(input);
            let Some(size) = bits.take(3) else {
                return Ok(None);
            };
            self.known.push(size.to_le_bytes()[0]);
        }
        let mut sizes = [0; ORDER.len()];
        for (&symbol, &size) in ORDER.iter().zip(&self.known) {
            sizes[usize::from(symbol)] = size;
        }
        self.known.clear();
        Code::new(&sizes, Gaps::Never).map(Some)
    }

    /// Reads the codes. `None` if more input is needed.
    fn codes(
        &mut self,
        code: &Code,
        bits: &mut Bits,
        input: &mut Input<'_>,
    ) -> Result<Option<Codes>, Error> {
        let count = self.literals + self.distances;
        while self.known.len() < count {
            bits.fill(input);
            let mut ahead = *bits;
            let Some(symbol) = code.next(&mut ahead)? else {
                return Ok(None);
            };
            let (length, base, extra) = match symbol {
                16 => (self.known.last().copied().ok_or(Error::Repeat)?, 3, 2),
                17 => (0, 3, 3),
                18 => (0, 11, 7),
                length => (length.to_le_bytes()[0], 1, 0),
            };
            let Some(more) = ahead.take(extra) else {
                return Ok(None);
            };
            *bits = ahead;
            let end = self.known.len() + base + more as usize;
            if end > count {
                return Err(Error::Repeat);
            }
            self.known.resize(end, length);
        }
        let (literals, distances) = self.known.split_at(self.literals);
        if literals[END] == 0 {
            return Err(Error::Code);
        }
        Ok(Some(Codes {
            literals: Code::new(literals, Gaps::WithOne)?,
            distances: Code::new(distances, Gaps::WithOneOrNone)?,
        }))
    }
}

impl Codes {
    /// The codes that a block need not describe.
    fn fixed() -> Result<Self, Error> {
        let mut literals = [8; 288];
        literals[144..256].fill(9);
        literals[256..280].fill(7);
        Ok(Self {
            literals: Code::new(&literals, Gaps::Never)?,
            distances: Code::new(&[5; 32], Gaps::Never)?,
        })
    }

    /// Decodes until the block is over, or something is missing. `left` is what of a repetition has no room.
    fn decode(
        &self,
        bits: &mut Bits,
        input: &mut Input<'_>,
        output: &mut Output<'_>,
        left: &mut Option<Repetition>,
    ) -> Result<Step, Error> {
        loop {
            // A repetition has at most 48 bits, so that all of one fits.
            bits.fill(input);
            let mut ahead = *bits;
            let Some(symbol) = self.literals.next(&mut ahead)? else {
                return Ok(Step::Short);
            };
            if let Ok(byte) = u8::try_from(symbol) {
                if output.bytes.len() >= output.end {
                    return Ok(Step::Full);
                }
                output.bytes.push(byte);
                *bits = ahead;
                continue;
            }
            if symbol == END {
                *bits = ahead;
                return Ok(Step::Done);
            }
            let Some(repetition) = self.repetition(symbol, &mut ahead)? else {
                return Ok(Step::Short);
            };
            if repetition.distance > output.window.len() + output.bytes.len() - output.start {
                return Err(Error::Distance);
            }
            *bits = ahead;
            *left = output.repeat(repetition);
            if left.is_some() {
                return Ok(Step::Full);
            }
        }
    }

    /// The repetition whose length has this symbol. `None` if its bits are not all there.
    #[inline]
    fn repetition(&self, symbol: usize, bits: &mut Bits) -> Result<Option<Repetition>, Error> {
        let index = symbol - END - 1;
        let (Some(&length), Some(&extra)) = (LENGTHS.get(index), LENGTH_BITS.get(index)) else {
            return Err(Error::Symbol);
        };
        let Some(more) = bits.take(u32::from(extra)) else {
            return Ok(None);
        };
        let length = usize::from(length) + more as usize;
        let Some(index) = self.distances.next(bits)? else {
            return Ok(None);
        };
        let (Some(&distance), Some(&extra)) = (DISTANCES.get(index), DISTANCE_BITS.get(index))
        else {
            return Err(Error::Symbol);
        };
        let more = bits.take(u32::from(extra));
        Ok(more.map(|more| Repetition {
            length,
            distance: usize::from(distance) + more as usize,
        }))
    }
}

impl Output<'_> {
    /// Appends a repetition, which must not start before the window. What there is no room for is returned.
    #[inline]
    fn repeat(&mut self, repetition: Repetition) -> Option<Repetition> {
        let Repetition { length, distance } = repetition;
        let mut left = length.min(self.end - self.bytes.len());
        let skipped = length - left;

        let written = self.bytes.len() - self.start;
        if distance > written {
            let from = self.window.len() - (distance - written);
            let old = &self.window[from..];
            let part = &old[..left.min(old.len())];
            self.bytes.extend_from_slice(part);
            left -= part.len();
        }
        // If it overlaps itself, each round has twice as much to copy from.
        let from = self.bytes.len().saturating_sub(distance);
        while left > 0 {
            let part = left.min(self.bytes.len() - from);
            self.bytes.extend_from_within(from..from + part);
            left -= part;
        }
        (skipped > 0).then_some(Repetition {
            length: skipped,
            distance,
        })
    }

    /// Appends `left` bytes as they are, and leaves in it how many are missing.
    fn store(&mut self, input: &mut Input<'_>, left: &mut usize) -> Step {
        let rest = input.rest();
        let room = self.end - self.bytes.len();
        let part = &rest[..rest.len().min(room).min(*left)];
        self.bytes.extend_from_slice(part);
        input.at += part.len();
        *left -= part.len();
        if *left == 0 {
            Step::Done
        } else if part.len() == room {
            Step::Full
        } else {
            Step::Short
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_stream_needs_no_more_memory() {
        // A stored block of 1000 zeros that is not the last.
        let mut block = [0; 1005];
        block[1..5].copy_from_slice(&[0xe8, 0x03, 0x17, 0xfc]);
        let mut decoder = Decoder::new(700);
        let mut output = Vec::new();
        for _ in 0..500 {
            let mut at = 0;
            while at < block.len() {
                output.clear();
                let progress = decoder.decompress(&block[at..], &mut output, Flush::None);
                at += progress.expect("a good stream").consumed;
            }
            assert!(decoder.window.capacity() <= 2 * WINDOW);
        }
        assert!(decoder.window.len() >= WINDOW);
    }
}
