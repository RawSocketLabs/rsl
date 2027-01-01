//! Incremental framing. Each byte is scanned once before typed decoding.
use super::{Decode, DecodeError, ErrorKind, Limits, MAX_DEPTH, Resource};
use alloc::vec::Vec;

/// Result of a detailed buffered read.
#[derive(Debug, PartialEq, Eq)]
pub enum Progress<T> {
    /// One complete message.
    Value(T),

    /// Lower bound on additional bytes before another attempt.
    Need(usize),

    /// Clean end after draining all messages.
    End,
}

/// Pending frame boundary state.
#[derive(Default)]
enum Scan {
    /// Looking for the first token.
    #[default]
    Start,

    /// A number needs a delimiter or EOF.
    Number,

    /// Remaining bytes of true, false or null.
    Literal(&'static [u8]),

    /// Inside a container or a quoted string.
    Nested {
        /// Open delimiters.
        depth: usize,

        /// Whether quotes protect structural punctuation.
        string: bool,

        /// Whether to ignore the next byte in a string.
        escaped: bool,
    },
}

/// Owned incremental buffer. Drain messages between feeds to release capacity.
#[derive(Default)]
pub struct Buffered {
    /// Message and queue bounds.
    limits: Limits,

    /// Unconsumed input, possibly preceded by a consumed prefix.
    bytes: Vec<u8>,

    /// First unread byte.
    head: usize,

    /// Next byte to scan.
    cursor: usize,

    /// Incremental boundary detector.
    scan: Scan,

    /// EOF was requested.
    ended: bool,

    /// Terminal typed or framing failure.
    failure: Option<DecodeError>,
}

impl Buffered {
    /// Configure finite limits for each message and the pending queue.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// Append an entire chunk. A full buffer can be drained and retried.
    ///
    /// # Errors
    /// Refuses input after EOF or beyond capacity without changing pending data.
    pub fn feed(&mut self, chunk: &[u8]) -> Result<(), DecodeError> {
        let pending = self.bytes.len() - self.head;
        if self.ended {
            return Err(DecodeError {
                kind: ErrorKind::InputEnded,
                offset: pending,
            });
        }
        if let Some(e) = &self.failure {
            return Err(e.clone());
        }
        let capacity = self.limits.input_bytes.saturating_add(1);
        if chunk.len() > capacity.saturating_sub(pending) {
            return Err(DecodeError {
                kind: ErrorKind::Limit(Resource::Buffer, capacity),
                offset: pending,
            });
        }
        if self.head >= pending && self.head > 0 {
            self.bytes.drain(..self.head);
            self.cursor -= self.head;
            self.head = 0;
        }
        self.bytes.extend_from_slice(chunk);
        Ok(())
    }

    /// Finalize trailing numbers and report unfinished frames on subsequent reads.
    pub fn end_input(&mut self) {
        self.ended = true;
    }

    /// Read an owned message. None means more input is needed or EOF is clean.
    ///
    /// # Errors
    /// Returns the first malformed, truncated or over-budget frame.
    pub fn try_next<T: for<'de> Decode<'de>>(&mut self) -> Result<Option<T>, DecodeError> {
        match self.detailed()? {
            Progress::Value(v) => Ok(Some(v)),
            _ => Ok(None),
        }
    }

    /// Read a message with a minimum hint or explicit clean EOF.
    ///
    /// # Errors
    /// A malformed message is terminal.
    pub fn detailed<T: for<'de> Decode<'de>>(&mut self) -> Result<Progress<T>, DecodeError> {
        if let Some(e) = &self.failure {
            return Err(e.clone());
        }
        let result = self.next_frame();
        if let Err(e) = &result {
            self.failure = Some(e.clone());
        }
        result
    }

    fn next_frame<T: for<'de> Decode<'de>>(&mut self) -> Result<Progress<T>, DecodeError> {
        while let Some(&b) = self.bytes.get(self.cursor) {
            if matches!(self.scan, Scan::Start) && matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.cursor += 1;
                self.head = self.cursor;
                continue;
            }
            if matches!(self.scan, Scan::Number)
                && !matches!(b, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
            {
                return self.take();
            }
            if self.cursor - self.head >= self.limits.input_bytes {
                return Err(DecodeError {
                    offset: self.cursor - self.head,
                    kind: ErrorKind::Limit(Resource::InputBytes, self.limits.input_bytes),
                });
            }
            self.cursor += 1;
            if self.scan.advance(b) {
                return self.take();
            }
            if let Scan::Nested { depth, .. } = self.scan {
                let limit = self.limits.depth.min(MAX_DEPTH);
                if depth > limit {
                    return Err(DecodeError {
                        offset: self.cursor - self.head - 1,
                        kind: ErrorKind::Limit(Resource::Depth, limit),
                    });
                }
            }
        }
        if self.ended {
            if self.head == self.cursor {
                return Ok(Progress::End);
            }
            return self.take();
        }
        Ok(Progress::Need(match self.scan {
            Scan::Literal(rest) => rest.len(),
            _ => 1,
        }))
    }

    fn take<T: for<'de> Decode<'de>>(&mut self) -> Result<Progress<T>, DecodeError> {
        let value = self.limits.decode(&self.bytes[self.head..self.cursor])?;
        self.head = self.cursor;
        self.scan = Scan::Start;
        Ok(Progress::Value(value))
    }
}

impl Scan {
    fn advance(&mut self, b: u8) -> bool {
        match self {
            Self::Start => {
                *self = match b {
                    b't' => Self::Literal(b"rue"),
                    b'f' => Self::Literal(b"alse"),
                    b'n' => Self::Literal(b"ull"),
                    b'-' | b'0'..=b'9' => Self::Number,
                    b'{' | b'[' | b'"' => Self::Nested {
                        depth: usize::from(b != b'"'),
                        string: b == b'"',
                        escaped: false,
                    },
                    _ => return true,
                }
            }
            Self::Number => {}
            Self::Literal(rest) => {
                if rest[0] != b {
                    return true;
                }
                *rest = &rest[1..];
                return rest.is_empty();
            }
            Self::Nested {
                depth,
                string,
                escaped,
            } => {
                if *escaped {
                    *escaped = false;
                } else if *string && b == b'\\' {
                    *escaped = true;
                } else if b == b'"' {
                    *string = !*string;
                } else if !*string {
                    match b {
                        b'{' | b'[' => *depth += 1,
                        b'}' | b']' => *depth -= 1,
                        _ => {}
                    }
                }
                return !*string && *depth == 0;
            }
        }
        false
    }
}
