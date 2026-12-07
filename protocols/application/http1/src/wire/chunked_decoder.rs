//! The chunked transfer coding.

// --- Internal modules ---
use crate::Error;

/// Where the decoder is in the chunked grammar.
#[derive(Clone, Copy, Debug)]
enum State {
    /// Reading the hexadecimal chunk size.
    Size {
        /// Accumulated chunk size in bytes.
        value: u64,

        /// Significant hexadecimal digits consumed, excluding leading zeros.
        digits: u8,

        /// Whether any size digit, including zero, has been read.
        any: bool,
    },

    /// In whitespace after a size, which may only lead to an extension or the line's end.
    SizeWhitespace {
        /// Parsed byte count retained while consuming trailing whitespace.
        value: u64,
    },

    /// In a chunk extension, which is skipped.
    Extension {
        /// Parsed byte count retained while skipping the extension.
        value: u64,
    },

    /// After the CR that ends a size line.
    SizeLf {
        /// Data byte count to use once the size line is complete.
        value: u64,
    },

    /// In a chunk's data.
    Data {
        /// Chunk payload bytes still to be copied.
        remaining: usize,
    },

    /// After a chunk's data, before its CR.
    DataCr,

    /// After that CR, before its LF.
    DataLf,

    /// In a trailer line.
    Trailer {
        /// Bytes already read on the current trailer line.
        line_len: usize,
    },

    /// After the CR that ends a trailer line.
    TrailerLf {
        /// Length of the trailer line before its terminating CR.
        line_len: usize,
    },

    /// The last chunk and the trailer section have been read.
    Done,

    /// Terminal state after a framing error or size-limit violation.
    Failed,
}

/// An incremental decoder for a chunked message body (RFC 9112 §7.1).
///
/// It takes input in pieces of any size and appends the decoded data to a caller's buffer.
/// Chunk extensions and trailer fields are skipped, with their sizes bounded. Every line
/// must end in CRLF.
#[derive(Clone, Debug)]
pub struct ChunkedDecoder {
    /// Grammar position to resume at the next input byte.
    state: State,

    /// The most decoded bytes the body may have.
    max_output: usize,

    /// Total data bytes declared by accepted chunks, independent of the caller's buffer.
    declared: usize,

    /// Bytes of size padding, chunk extension or trailer skipped so far.
    skipped: usize,
}

impl ChunkedDecoder {
    /// The most significant hexadecimal digits in a chunk size: enough for any 64-bit length.
    const MAX_SIZE_DIGITS: u8 = 16;
    /// The most bytes of size padding, chunk extensions and trailer fields skipped in one
    /// body.
    const MAX_SKIPPED: usize = 8 * 1024;
    /// The state at the start of a chunk.
    const START: State = State::Size {
        value: 0,
        digits: 0,
        any: false,
    };

    /// A decoder at the start of a chunked body that may decode to at most `max_output`
    /// bytes.
    #[must_use]
    pub const fn new(max_output: usize) -> Self {
        Self {
            state: Self::START,
            max_output,
            declared: 0,
            skipped: 0,
        }
    }

    /// Whether the whole body, through the line that ends the trailer section, was read.
    #[must_use]
    pub const fn is_done(&self) -> bool {
        matches!(self.state, State::Done)
    }

    /// Decodes as much of `input` as belongs to this body, appending data to `output`, and
    /// returns how many input bytes were used. That is all of them until the body ends;
    /// bytes after its end are left for the caller.
    ///
    /// # Errors
    ///
    /// [`Error::Framing`] when the input is not a chunked body, and
    /// [`Error::BodyTooLarge`] if a chunk takes the body or `output` past the limit.
    /// Draining or replacing `output` does not reset the body limit. After an error every
    /// later call fails with [`Error::InvalidState`].
    pub fn decode(&mut self, input: &[u8], output: &mut Vec<u8>) -> Result<usize, Error> {
        if matches!(self.state, State::Failed) {
            return Err(Error::InvalidState);
        }
        let mut used = 0;
        while used < input.len() && !self.is_done() {
            if let State::Data { remaining } = self.state {
                let available = input.len() - used;
                // The caller may have added to the buffer since the size line arrived.
                if remaining > self.max_output.saturating_sub(output.len()) {
                    self.state = State::Failed;
                    return Err(Error::BodyTooLarge);
                }
                let count = remaining.min(available);
                output.extend_from_slice(&input[used..used + count]);
                used += count;
                let remaining = remaining - count;
                self.state = if remaining == 0 {
                    State::DataCr
                } else {
                    State::Data { remaining }
                };
                continue;
            }
            match self.step(input[used], output.len()) {
                Ok(state) => self.state = state,
                Err(error) => {
                    self.state = State::Failed;
                    return Err(error);
                }
            }
            used += 1;
        }
        Ok(used)
    }

    /// Advances over one byte that is not chunk data.
    fn step(&mut self, byte: u8, output_len: usize) -> Result<State, Error> {
        Ok(match (self.state, byte) {
            (State::Size { value, digits, .. }, _) if byte.is_ascii_hexdigit() => {
                let digit = (byte as char).to_digit(16).map_or(0, u64::from);
                // Leading zeros carry no value; they are bounded as padding instead.
                let significant = value != 0 || digit != 0;
                if !significant {
                    self.skip()?;
                } else if digits == Self::MAX_SIZE_DIGITS {
                    return Err(Error::Framing("a chunk size is too large"));
                }
                State::Size {
                    value: value << 4 | digit,
                    digits: digits + u8::from(significant),
                    any: true,
                }
            }
            (State::Size { any: false, .. }, _) => {
                return Err(Error::Framing("a chunk size is missing"));
            }
            (
                State::Size { value, .. }
                | State::SizeWhitespace { value }
                | State::Extension { value },
                b'\r',
            ) => State::SizeLf { value },
            (State::Size { value, .. } | State::SizeWhitespace { value }, b' ' | b'\t') => {
                self.skip()?;
                State::SizeWhitespace { value }
            }
            (State::Size { value, .. } | State::SizeWhitespace { value }, b';') => {
                self.skip()?;
                State::Extension { value }
            }
            (State::Extension { value }, byte) if byte != b'\n' => {
                self.skip()?;
                State::Extension { value }
            }
            (State::SizeLf { value: 0 }, b'\n') => State::Trailer { line_len: 0 },
            (State::SizeLf { value }, b'\n') => {
                let size = usize::try_from(value).map_err(|_| Error::BodyTooLarge)?;
                let room = self
                    .max_output
                    .saturating_sub(self.declared.max(output_len));
                if size > room {
                    return Err(Error::BodyTooLarge);
                }
                self.declared += size;
                State::Data { remaining: size }
            }
            (State::DataCr, b'\r') => State::DataLf,
            (State::DataLf, b'\n') => Self::START,
            (State::Trailer { line_len }, b'\r') => State::TrailerLf { line_len },
            (State::Trailer { line_len }, byte) if byte != b'\n' => {
                self.skip()?;
                State::Trailer {
                    line_len: line_len + 1,
                }
            }
            (State::TrailerLf { line_len: 0 }, b'\n') => State::Done,
            (State::TrailerLf { .. }, b'\n') => State::Trailer { line_len: 0 },
            _ => return Err(Error::Framing("the body is not validly chunked")),
        })
    }

    /// Counts one skipped byte against the bound on extensions and trailers.
    fn skip(&mut self) -> Result<(), Error> {
        self.skipped += 1;
        if self.skipped > Self::MAX_SKIPPED {
            return Err(Error::Framing("chunk extensions or trailers are too long"));
        }
        Ok(())
    }
}
