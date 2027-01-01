//! Incremental input, independent of the transport and its read sizes.

use alloc::vec::Vec;

use crate::{Error, Item, MAX_HEAD};

/// A reusable buffer for one item. Supply bytes in order and keep the
/// unconsumed suffix for the next call. Each byte is scanned a bounded
/// number of times, even when received one byte at a time.
#[derive(Debug, Default)]
pub struct Decoder {
    /// Present item, without leading empty lines.
    bytes: Vec<u8>,

    /// After the head, the exact number of bytes still to collect.
    remaining: Option<usize>,
}

impl Decoder {
    /// Start on an item boundary without allocating.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            bytes: Vec::new(),
            remaining: None,
        }
    }

    /// True between items, including immediately after returning one.
    /// A false result at the end of the stream indicates truncation.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty() || self.remaining == Some(0)
    }

    /// Consume at most one item from the front of a chunk, advancing
    /// `input`. Returns `None` only after exhausting an incomplete chunk.
    /// The returned item borrows the decoder until the next call.
    ///
    /// # Errors
    /// Invalid message syntax or a size limit. Discard this decoder and
    /// stop processing that stream after an error.
    pub fn feed(&mut self, input: &mut &[u8]) -> Result<Option<Item<'_>>, Error> {
        if self.remaining == Some(0) {
            self.remaining = None;
            self.bytes.clear();
        }

        // Only the text head or four-byte prefix needs a delimiter check.
        let remaining = loop {
            if let Some(left) = self.remaining {
                break left;
            }
            if self.bytes.len() >= MAX_HEAD {
                return Err(Error::HeadTooLong);
            }
            let Some((&next, rest)) = input.split_first() else {
                return Ok(None);
            };
            *input = rest;
            self.bytes.push(next);
            if self.bytes == b"\r\n" {
                self.bytes.clear();
                continue;
            }
            let ready = if self.bytes[0] == b'$' {
                self.bytes.len() == 4
            } else {
                self.bytes.ends_with(b"\r\n\r\n")
            };
            if ready {
                break Item::head(&self.bytes)?.1;
            }
        };
        let (body, rest) = input.split_at(remaining.min(input.len()));
        self.bytes.extend_from_slice(body);
        *input = rest;
        self.remaining = Some(remaining - body.len());
        if remaining != body.len() {
            return Ok(None);
        }
        let (item, tail) = Item::parse(&self.bytes)?;
        debug_assert_eq!(tail, []);
        Ok(Some(item))
    }
}
