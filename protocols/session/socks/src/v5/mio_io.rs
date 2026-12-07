// --- Standard library ---
use std::{
    io::{self, Read, Write},
    mem,
};

// --- Workspace dependencies ---
use bnb::{BitDecode, BitEncode};
use mio::Interest;

// --- Internal modules ---
use crate::{Stream, error::Error, io::stream::MAX_FRAME_LEN};

/// Partial handshake I/O retained between readiness notifications.
pub(crate) struct Io<S> {
    /// Transport and prefetched input until handoff or closure.
    stream: Option<Stream<S>>,

    /// Encoded message awaiting transmission.
    output: Vec<u8>,

    /// Prefix of the queued message already accepted by the transport.
    written: usize,

    /// Readiness needed for the next operation.
    pub(crate) interest: Interest,

    /// Remaining I/O operations allowed in the current turn.
    budget: usize,

    /// Whether a fairness yield requires immediate continuation.
    pub(crate) again: bool,
}

impl<S: Read + Write> Io<S> {
    pub(crate) fn new(stream: S) -> Self {
        Self {
            stream: Some(Stream::new(stream)),
            output: Vec::new(),
            written: 0,
            interest: Interest::READABLE,
            budget: 64,
            again: false,
        }
    }

    pub(crate) fn stream(&mut self) -> Result<&mut Stream<S>, Error> {
        self.stream.as_mut().ok_or(Error::InvalidState)
    }

    pub(crate) fn take(&mut self) -> Option<Stream<S>> {
        self.stream.take()
    }

    pub(crate) fn begin(&mut self) {
        self.budget = 64;
        self.again = false;
    }

    fn spend(&mut self) -> bool {
        self.again = self.budget == 0;
        if self.again {
            false
        } else {
            self.budget -= 1;
            true
        }
    }

    pub(crate) fn close(&mut self) {
        self.stream = None;
        self.output.clear();
        self.again = false;
    }

    pub(crate) fn is_open(&self) -> bool {
        self.stream.is_some()
    }

    pub(crate) fn queue<T: BitEncode>(&mut self, message: &T) -> Result<(), Error> {
        self.output = bnb::bitstream::encode_to_vec(message, T::LAYOUT)?;
        self.written = 0;
        self.interest = Interest::WRITABLE;
        Ok(())
    }

    pub(crate) fn flush(&mut self) -> Result<bool, Error> {
        while self.written < self.output.len() {
            let output = mem::take(&mut self.output);
            let result = self.write_bytes(&output[self.written..]);
            self.output = output;
            let Some(count) = result? else {
                return Ok(false);
            };
            self.written += count;
        }
        if !self.flush_transport()? {
            return Ok(false);
        }
        self.output.clear();
        self.written = 0;
        Ok(true)
    }

    /// Write once within the fairness budget; `None` means blocked or yielded.
    pub(crate) fn write_bytes(&mut self, bytes: &[u8]) -> Result<Option<usize>, Error> {
        self.interest = Interest::WRITABLE;
        loop {
            if !self.spend() {
                return Ok(None);
            }
            match self.stream()?.write(bytes) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(count) => return Ok(Some(count)),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Flush the transport within the fairness budget; `false` means blocked or yielded.
    pub(crate) fn flush_transport(&mut self) -> Result<bool, Error> {
        loop {
            if !self.spend() {
                return Ok(false);
            }
            match self.stream()?.flush() {
                Ok(()) => return Ok(true),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Read once within the fairness budget; `None` means blocked or yielded, zero is EOF.
    pub(crate) fn read_bytes(&mut self, bytes: &mut [u8]) -> Result<Option<usize>, Error> {
        self.interest = Interest::READABLE;
        loop {
            if !self.spend() {
                return Ok(None);
            }
            match self.stream()?.read(bytes) {
                Ok(count) => return Ok(Some(count)),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub(crate) fn receive<T: BitDecode + BitEncode>(&mut self) -> Result<Option<T>, Error> {
        self.interest = Interest::READABLE;
        let stream = self.stream.as_mut().ok_or(Error::InvalidState)?;
        let mut reader = Budget {
            reader: &mut stream.inner,
            remaining: &mut self.budget,
            again: &mut self.again,
        };
        let mut scratch = [0; MAX_FRAME_LEN];
        match bnb::net::read_message(&mut reader, &mut stream.buffered, &mut scratch)
            .map_err(Error::from)
        {
            Ok(message) => Ok(Some(message)),
            Err(Error::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        }
    }
}

// A budget yield must schedule an immediate continuation, unlike real WouldBlock.
/// Borrowed reader that charges transport operations against the current turn.
struct Budget<'a, S> {
    /// Underlying reader used while budget remains.
    reader: &'a mut S,

    /// Shared count of operations still permitted.
    remaining: &'a mut usize,

    /// Flag requesting another turn when the budget is exhausted.
    again: &'a mut bool,
}
impl<S: Read> Read for Budget<'_, S> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if *self.remaining == 0 {
            *self.again = true;
            Err(io::ErrorKind::WouldBlock.into())
        } else {
            *self.remaining -= 1;
            self.reader.read(bytes)
        }
    }
}
