//! Blocking drivers for the in-memory codec and the incremental framer.
use crate::{DecodeError, Decoder, EncodeError, Encoder, Stream, XmlDecode, XmlElement, XmlEncode};
use alloc::vec::Vec;
use core::{error::Error, fmt};
use std::io::{self, Read, Write};

/// Failure reading an XML document or frame with the `std` feature.
#[derive(Debug)]
#[non_exhaustive]
pub enum ReadError {
    /// The underlying reader failed.
    Io(io::Error),

    /// XML framing, limits or typed decoding failed.
    Decode(DecodeError),
}

/// Failure writing an XML document with the `std` feature.
#[derive(Debug)]
#[non_exhaustive]
pub enum WriteError {
    /// The writer failed, possibly after accepting a prefix.
    Io(io::Error),

    /// Encoding failed before any bytes were written.
    Encode(EncodeError),
}

macro_rules! io_error {
    ($name:ident, $variant:ident, $codec:ty) => {
        impl From<io::Error> for $name {
            fn from(error: io::Error) -> Self {
                Self::Io(error)
            }
        }

        impl From<$codec> for $name {
            fn from(error: $codec) -> Self {
                Self::$variant(error)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self {
                    Self::Io(e) => e.fmt(f),
                    Self::$variant(e) => e.fmt(f),
                }
            }
        }

        impl Error for $name {
            fn source(&self) -> Option<&(dyn Error + 'static)> {
                Some(match self {
                    Self::Io(e) => e,
                    Self::$variant(e) => e,
                })
            }
        }
    };
}
io_error!(ReadError, Decode, DecodeError);
io_error!(WriteError, Encode, EncodeError);

/// Decode one complete document through EOF with the default limits (`std`).
/// Use [`Stream::read_next`] for consecutive roots on a persistent connection.
/// # Errors
/// See [`Decoder::from_reader`] for byte limits and failure behavior.
pub fn from_reader<T: XmlElement + for<'de> XmlDecode<'de>>(
    input: &mut (impl Read + ?Sized),
) -> Result<T, ReadError> {
    Decoder::default().from_reader(input)
}

impl Decoder {
    /// Buffer a finite document through EOF and decode it, including its epilog.
    /// The result owns its data. For large reports see [`Self::records`].
    /// # Errors
    /// Reads at most one byte beyond the byte limit to detect overflow. Reports
    /// I/O and decoding errors separately. Consumed bytes cannot be rolled back.
    pub fn from_reader<T: XmlElement + for<'de> XmlDecode<'de>>(
        &self,
        input: &mut (impl Read + ?Sized),
    ) -> Result<T, ReadError> {
        let mut bytes = Vec::new();
        let limit = (self.limits.bytes as u64).saturating_add(1);
        input.take(limit).read_to_end(&mut bytes)?;
        Ok(self.decode_exact(&bytes)?)
    }
}

/// Encode a document with default settings and write it without flushing (`std`).
/// For a byte vector use [`XmlEncode::to_bytes`] or [`XmlEncode::encode_into`] directly.
/// # Errors
/// See [`Encoder::to_writer`] for partial writes and encoding failures.
pub fn to_writer<T: XmlElement + XmlEncode>(
    output: &mut (impl Write + ?Sized),
    value: &T,
) -> Result<(), WriteError> {
    Encoder::new().to_writer(output, value)
}

impl Encoder {
    /// Stage one complete document and write all bytes without flushing.
    /// For large reports see [`Self::records`].
    /// # Errors
    /// Encoding errors leave the destination untouched. An I/O error may leave
    /// a prefix written, so retrying the whole document can duplicate bytes.
    pub fn to_writer<T: XmlElement + XmlEncode>(
        &self,
        output: &mut (impl Write + ?Sized),
        value: &T,
    ) -> Result<(), WriteError> {
        output.write_all(&self.to_vec(value)?)?;
        Ok(())
    }
}

impl Stream {
    /// Read one owned message, returning as soon as its root closes.
    /// Reuse this stream with the same reader to retain any read-ahead.
    /// Returns `None` at clean EOF, including trailing XML whitespace.
    /// # Errors
    /// Retries interrupted reads. Other I/O errors leave buffered bytes available
    /// for a later call. [`Self::next_owned`] and [`Self::finish`] determine XML
    /// errors. A full unread window fails before another read, even to probe EOF.
    pub fn read_next<T: XmlElement + for<'de> XmlDecode<'de>>(
        &mut self,
        input: &mut (impl Read + ?Sized),
    ) -> Result<Option<T>, ReadError> {
        loop {
            if let Some(value) = self.next_owned()? {
                return Ok(Some(value));
            }
            let mut buffer = self.receive_buffer(8192)?;
            match input.read(&mut buffer) {
                Ok(0) => {
                    self.finish()?;
                    return Ok(None);
                }
                Ok(n) => buffer.commit(n)?,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}
