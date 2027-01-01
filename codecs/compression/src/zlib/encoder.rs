//! Puts the header and the checksum around a stream.

use alloc::vec::Vec;
use core::convert::Infallible;

use super::adler::Adler;
use crate::deflate;
use crate::{Compressor, Flush, Progress};

/// Says that the stream is DEFLATE with a window of 32 KiB, and that it was neither made in a hurry nor with special care.
const HEADER: [u8; 2] = [0x78, 0x9c];

/// Makes a zlib stream.
///
/// ```
/// use compression::zlib::{Decoder, Encoder};
///
/// let stream = Encoder::encode(b"to be or not to be");
/// assert_eq!(Decoder::decode(&stream, 100)?, b"to be or not to be");
/// # Ok::<(), compression::zlib::Error>(())
/// ```
#[derive(Clone, Debug, Default)]
pub struct Encoder {
    /// Makes what is between the header and the checksum.
    inner: deflate::Encoder,

    /// The checksum of the input so far.
    sum: Adler,

    /// Whether the header was written.
    has_started: bool,

    /// Whether the checksum was written.
    is_finished: bool,
}

impl Encoder {
    /// An encoder at the start of a stream.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A whole stream for these bytes.
    #[must_use]
    pub fn encode(bytes: &[u8]) -> Vec<u8> {
        let mut stream = Vec::new();
        let Ok(_) = Self::new().compress(bytes, &mut stream, Flush::Finish);
        stream
    }
}

impl Compressor for Encoder {
    type Error = Infallible;

    /// Consumes all of `input`, in the same way as [`deflate::Encoder`].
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
        if !self.has_started {
            output.extend_from_slice(&HEADER);
            self.has_started = true;
        }
        self.sum.add(input);
        let progress = self.inner.compress(input, output, flush)?;
        if flush == Flush::Finish {
            output.extend_from_slice(&self.sum.value().to_be_bytes());
            self.is_finished = true;
        }
        Ok(Progress {
            produced: output.len() - start,
            ..progress
        })
    }

    fn reset(&mut self) {
        *self = Self::new();
    }
}
