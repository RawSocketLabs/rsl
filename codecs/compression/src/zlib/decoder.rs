//! Takes the header and the checksum off a stream.

use alloc::vec::Vec;
use core::ops::BitAnd;

use super::Error;
use super::adler::Adler;
use crate::deflate;
use crate::{Decompressor, Flush, Progress};

/// Decodes a zlib stream.
///
/// Once a call fails, all later ones do with the same error, until [`Decompressor::reset`]. What came before the fault
/// is in the output. The checksum comes last, so only [`Decompressor::is_finished`] says that all of it is right.
///
/// The header also says how far back repetitions go at most. That is not held against the stream, as with zlib itself.
#[derive(Clone, Debug)]
pub struct Decoder {
    /// Decodes what is between the header and the checksum.
    inner: deflate::Decoder,

    /// What comes next.
    state: State,

    /// The checksum of the output so far.
    sum: Adler,
}

/// What comes next in the stream.
#[derive(Clone, Copy, Debug)]
enum State {
    /// The header, of which these bytes are known.
    Header(Known<2>),

    /// Compressed bytes.
    Body,

    /// The checksum, of which these bytes are known.
    Checksum(Known<4>),

    /// Nothing.
    End,

    /// Something that is no stream.
    Failed(Error),
}

/// The first `count` of a few bytes that belong together.
#[derive(Clone, Copy, Debug)]
struct Known<const SIZE: usize> {
    /// The bytes, and 0 for those that are not known.
    bytes: [u8; SIZE],

    /// How many are known.
    count: usize,
}

impl<const SIZE: usize> Known<SIZE> {
    /// None of them.
    const NONE: Self = Self {
        bytes: [0; SIZE],
        count: 0,
    };

    /// Takes bytes from the front of `input` until all are known. `None` if some are missing.
    fn fill(&mut self, input: &mut &[u8]) -> Option<[u8; SIZE]> {
        while self.count < SIZE {
            let (&byte, rest) = input.split_first()?;
            self.bytes[self.count] = byte;
            self.count += 1;
            *input = rest;
        }
        Some(self.bytes)
    }
}

impl Decoder {
    /// A decoder at the start of a stream. Each call appends at most `most` bytes, as with [`deflate::Decoder::new`].
    #[must_use]
    pub const fn new(most: usize) -> Self {
        Self {
            inner: deflate::Decoder::new(most),
            state: State::Header(Known::NONE),
            sum: Adler::new(),
        }
    }

    /// Everything in a stream that is all there, which may be at most `most` bytes.
    ///
    /// # Errors
    ///
    /// Fails if `stream` is damaged, has more in it, or is not a single stream and nothing else.
    pub fn decode(stream: &[u8], most: usize) -> Result<Vec<u8>, Error> {
        let mut output = Vec::new();
        let mut decoder = Self::new(most);
        let progress = decoder.decompress(stream, &mut output, Flush::Finish)?;
        if !decoder.is_finished() || output.len() > most {
            return Err(Error::TooLong(most));
        }
        match stream.len() - progress.consumed {
            0 => Ok(output),
            extra => Err(Error::Extra(extra)),
        }
    }

    /// Goes on until the stream is over, or something is missing for the next step. That fails if it is input, and
    /// `flush` says that there is no more.
    fn run(&mut self, input: &mut &[u8], output: &mut Vec<u8>, flush: Flush) -> Result<(), Error> {
        let short = match flush {
            Flush::Finish => Err(Error::Truncated),
            Flush::None | Flush::Sync => Ok(()),
        };
        loop {
            self.state = match &mut self.state {
                State::Header(known) => {
                    let Some([method, flags]) = known.fill(input) else {
                        return short;
                    };
                    check(method, flags)?;
                    State::Body
                }
                State::Body => {
                    let start = output.len();
                    let result = self.inner.decompress(input, output, flush);
                    self.sum.add(&output[start..]);
                    let progress = result?;
                    *input = &input[progress.consumed..];
                    if !self.inner.is_finished() {
                        return Ok(());
                    }
                    State::Checksum(Known::NONE)
                }
                State::Checksum(known) => {
                    let Some(bytes) = known.fill(input) else {
                        return short;
                    };
                    if u32::from_be_bytes(bytes) != self.sum.value() {
                        return Err(Error::Checksum);
                    }
                    State::End
                }
                State::End => return Ok(()),
                State::Failed(error) => return Err(*error),
            };
        }
    }
}

/// Checks the header of a stream.
fn check(method: u8, flags: u8) -> Result<(), Error> {
    let is_deflate = method % 16 == 8 && method / 16 <= 7;
    if !is_deflate || u16::from_be_bytes([method, flags]) % 31 != 0 {
        Err(Error::Header)
    } else if flags.bitand(0x20) != 0 {
        Err(Error::Dictionary)
    } else {
        Ok(())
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
        let mut rest = input;
        if let Err(error) = self.run(&mut rest, output, flush) {
            self.state = State::Failed(error);
            return Err(error);
        }
        Ok(Progress {
            consumed: input.len() - rest.len(),
            produced: output.len() - start,
        })
    }

    /// Whether the stream is over and its checksum is right.
    fn is_finished(&self) -> bool {
        matches!(self.state, State::End)
    }

    fn reset(&mut self) {
        self.inner.reset();
        self.state = State::Header(Known::NONE);
        self.sum = Adler::new();
    }
}
