// --- Standard library ---
use std::{
    io::{self, Read, Write},
    net::TcpStream,
    time::{Duration, Instant},
};

// --- Internal modules ---
use crate::error::Error;
pub(crate) fn deadline(timeout: Duration) -> Result<Instant, Error> {
    super::deadline::deadline(Instant::now(), timeout)
}

pub(crate) fn remaining(deadline: Instant) -> io::Result<Duration> {
    super::deadline::remaining(deadline, Instant::now())
}

/// Socket wrapper enforcing the remaining setup budget on blocking I/O.
pub(crate) struct Deadline {
    /// TCP transport owned during negotiation.
    pub(crate) stream: TcpStream,

    /// Absolute expiry shared by reads and writes.
    pub(crate) deadline: Instant,
}

/// Clear protocol timeouts while preserving every prefetched application byte.
pub(crate) fn unbounded(
    stream: crate::Stream<Deadline>,
) -> Result<crate::Stream<TcpStream>, Error> {
    let (transport, buffered) = stream.into_parts();
    transport.stream.set_read_timeout(None)?;
    transport.stream.set_write_timeout(None)?;
    Ok(crate::Stream::from_parts(transport.stream, buffered))
}

impl Read for Deadline {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.stream
            .set_read_timeout(Some(remaining(self.deadline)?))?;
        self.stream.read(bytes)
    }
}

impl Write for Deadline {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stream
            .set_write_timeout(Some(remaining(self.deadline)?))?;
        self.stream.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}
