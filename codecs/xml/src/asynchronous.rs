//! Tokio drivers. All framing and typed conversion stay in the synchronous core.
use crate::{
    Decoder, Encoder, ReadError, ReceiveBuffer, RecordStream, Stream, WriteError, XmlDecode,
    XmlElement, XmlEncode,
};
use alloc::vec::Vec;
use std::io::ErrorKind;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const CHUNK: usize = 8192;

/// Limit consecutive ready operations even on transports without a Tokio budget.
#[derive(Default)]
struct Budget(u8);

impl Budget {
    async fn before_io(&mut self) {
        if self.0 == 32 {
            tokio::task::yield_now().await;
            self.0 = 0;
        }
        self.0 += 1;
    }
}

/// Decode one finite Tokio input through EOF with default settings.
/// Use [`Stream::read_next_async`] for consecutive roots on a live connection.
/// # Errors
/// See [`Decoder::from_async_reader`] for limits and cancellation.
pub async fn from_async_reader<T: XmlElement + for<'de> XmlDecode<'de>>(
    input: &mut (impl AsyncRead + Unpin + ?Sized),
) -> Result<T, ReadError> {
    Decoder::default().from_async_reader(input).await
}

impl Decoder {
    /// Stage a finite document, then check the model and epilog.
    /// Dropping the future discards bytes already read. To resume after a
    /// timeout, pin the future and pass a mutable borrow to the timeout.
    /// # Errors
    /// Reports transport and decode errors separately. Reads at most one
    /// excess byte to distinguish an exact fit from an oversized input.
    pub async fn from_async_reader<T: XmlElement + for<'de> XmlDecode<'de>>(
        &self,
        input: &mut (impl AsyncRead + Unpin + ?Sized),
    ) -> Result<T, ReadError> {
        let limit = self.limits.bytes.saturating_add(1);
        let mut bytes = Vec::with_capacity(limit.min(1024));
        let mut budget = Budget::default();
        while bytes.len() < limit {
            budget.before_io().await;
            let ask = (limit - bytes.len()).min(CHUNK);

            // A Vec with no spare room would grow even to discover EOF.
            let read = if bytes.len() == bytes.capacity() {
                let mut probe = [0];
                let result = input.read(&mut probe).await;
                if matches!(result, Ok(1)) {
                    bytes.push(probe[0]);
                }
                result
            } else {
                (&mut *input).take(ask as u64).read_buf(&mut bytes).await
            };
            match read {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(self.decode_exact(&bytes)?)
    }
}

/// Stage and write one document with default settings, without flushing.
/// # Errors
/// See [`Encoder::to_async_writer`] for partial writes and cancellation.
pub async fn to_async_writer<T: XmlElement + XmlEncode>(
    output: &mut (impl AsyncWrite + Unpin + ?Sized),
    value: &T,
) -> Result<(), WriteError> {
    Encoder::new().to_async_writer(output, value).await
}

impl Encoder {
    /// Encode before writing. Caller owns flushing and shutdown.
    /// # Errors
    /// Encoding failure writes nothing. Cancellation or an I/O failure can
    /// leave a prefix written. Never restart from byte zero on that transport.
    /// For resumable writes keep the encoded slice and use Tokio's
    /// `write_all_buf(&mut pending)` with the same suffix across attempts.
    pub async fn to_async_writer<T: XmlElement + XmlEncode>(
        &self,
        output: &mut (impl AsyncWrite + Unpin + ?Sized),
        value: &T,
    ) -> Result<(), WriteError> {
        let bytes = self.to_vec(value)?;
        let mut pending = bytes.as_slice();
        let mut budget = Budget::default();
        while !pending.is_empty() {
            budget.before_io().await;
            match output.write(pending).await {
                Ok(0) => return Err(std::io::Error::from(ErrorKind::WriteZero).into()),
                Ok(n) => pending = &pending[n..],
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
}

/// No suspension point between accepting bytes and committing them to the owner.
async fn receive(
    input: &mut (impl AsyncRead + Unpin + ?Sized),
    mut slot: ReceiveBuffer<'_>,
    budget: &mut Budget,
) -> Result<bool, ReadError> {
    loop {
        budget.before_io().await;
        match input.read(&mut slot).await {
            Ok(n) => {
                slot.commit(n)?;
                return Ok(n != 0);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
}

impl Stream {
    /// Read one owned root, retaining read-ahead. Returns `None` at clean EOF.
    /// After cancellation resume with this stream, reader and model.
    /// # Errors
    /// Reports I/O failures, full windows, malformed or truncated input and
    /// model failures following [`Self::next_owned`] and [`Self::finish`].
    pub async fn read_next_async<T: XmlElement + for<'de> XmlDecode<'de>>(
        &mut self,
        input: &mut (impl AsyncRead + Unpin + ?Sized),
    ) -> Result<Option<T>, ReadError> {
        let mut budget = Budget::default();
        loop {
            if let Some(value) = self.next_owned()? {
                return Ok(Some(value));
            }
            if !receive(input, self.receive_buffer(CHUNK)?, &mut budget).await? {
                self.finish()?;
                return Ok(None);
            }
        }
    }
}

impl<T: XmlElement + for<'de> XmlDecode<'de>> RecordStream<T> {
    /// Read a provisional row. At transport EOF returns `None`. Always call
    /// [`Self::finish`] afterwards to validate the suffix and obtain metadata.
    /// Resume after cancellation with this record stream and the same reader.
    /// The stream and summary can move between tasks. With a `Send` reader
    /// and record type you can drive this loop inside `tokio::spawn`.
    /// # Errors
    /// Reports transport errors, exhausted windows and [`Self::next_owned`] errors.
    pub async fn read_next_async(
        &mut self,
        input: &mut (impl AsyncRead + Unpin + ?Sized),
    ) -> Result<Option<T>, ReadError> {
        let mut budget = Budget::default();
        loop {
            if let Some(value) = self.next_owned()? {
                return Ok(Some(value));
            }
            if !receive(input, self.receive_buffer(CHUNK)?, &mut budget).await? {
                return Ok(None);
            }
        }
    }
}
