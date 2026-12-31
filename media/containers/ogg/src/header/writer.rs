//! One logical stream of complete packets (RFC 3533 sections 4 to 6).

use alloc::vec::Vec;
use core::fmt;

use super::{Header, Sum};

/// Append pages of a single Ogg stream. The caller groups complete packets,
/// supplies the granule position of the last packet on each page and decides
/// when to end the stream. Each page is complete as soon as it is written.
///
/// ```
/// use media_ogg::Writer;
///
/// let mut output = Vec::new();
/// let mut writer = Writer::new(7);
/// writer.write([&b"first"[..]], 0, &mut output)?;
/// writer.finish([&b"second"[..], b"third"], 960, &mut output)?;
/// # Ok::<(), media_ogg::WriteError>(())
/// ```
#[derive(Debug)]
pub struct Writer {
    /// The caller's identifier for this logical stream.
    serial: u32,

    /// Which page can be written next.
    state: State,
}

/// Sequence numbers can wrap back to zero without starting a new stream.
#[derive(Debug)]
enum State {
    /// The identification header, on its own.
    First,

    /// Any later page and its sequence number.
    Next(u32),

    /// No pages can follow the end of the stream.
    Done,
}

/// Why a page could not be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteError {
    /// No packets were supplied. A single zero-length packet is allowed.
    Empty,

    /// More than one packet on the first page.
    First,

    /// The packets need more than 255 segments. A packet uses one segment
    /// per full 255 bytes and one more for its end, even if empty.
    TooLarge,

    /// The caller's output buffer cannot grow to hold this page.
    NoSpace,

    /// All ones is reserved for pages on which no packet ends.
    Position,

    /// A page with the end-of-stream flag has already been written.
    Finished,
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Empty => "an Ogg page needs at least one packet",
            Self::First => "the first Ogg page needs exactly one packet",
            Self::TooLarge => "the packets need more than 255 Ogg segments",
            Self::NoSpace => "the output buffer cannot hold another Ogg page",
            Self::Position => "the Ogg granule position is reserved for a partial packet",
            Self::Finished => "the Ogg stream has already ended",
        })
    }
}

impl core::error::Error for WriteError {}

impl Writer {
    /// Start a stream. Choose a random serial number distinct from every
    /// other serial in the same file, even when chaining streams.
    #[must_use]
    pub const fn new(serial: u32) -> Self {
        Self {
            serial,
            state: State::First,
        }
    }

    /// How many complete packets of this size fit on a page. Zero if
    /// even one would need to span pages.
    #[must_use]
    pub const fn capacity(packet_bytes: usize) -> usize {
        255 / (packet_bytes / 255 + 1)
    }

    /// Size in bytes of a page containing `count` packets of equal size,
    /// including its header and segment table. None if empty or too large.
    #[must_use]
    pub const fn page_size(packet_bytes: usize, count: usize) -> Option<usize> {
        if count == 0 || count > Self::capacity(packet_bytes) {
            return None;
        }
        Some(Header::SIZE + count * (packet_bytes + packet_bytes / 255 + 1))
    }

    /// Append one page. The first call must supply just the identification
    /// header. Keep any other header packets separate from media data.
    /// Supply positions in playback order according to the codec. They
    /// may repeat, as on the two header pages of Ogg Opus. This writer
    /// cannot infer or validate their timing from the packet bytes.
    ///
    /// # Errors
    ///
    /// A [`WriteError`] leaves both the stream and output unchanged.
    pub fn write<'a>(
        &mut self,
        packets: impl IntoIterator<Item = &'a [u8]>,
        position: u64,
        output: &mut Vec<u8>,
    ) -> Result<(), WriteError> {
        self.page(packets, position, false, output)
    }

    /// Like [`Self::write`], setting the end-of-stream flag on this page.
    /// No further pages are accepted after success.
    ///
    /// # Errors
    ///
    /// As for [`Self::write`]. A failed final page can be retried.
    pub fn finish<'a>(
        &mut self,
        packets: impl IntoIterator<Item = &'a [u8]>,
        position: u64,
        output: &mut Vec<u8>,
    ) -> Result<(), WriteError> {
        self.page(packets, position, true, output)
    }

    fn page<'a>(
        &mut self,
        packets: impl IntoIterator<Item = &'a [u8]>,
        position: u64,
        last: bool,
        output: &mut Vec<u8>,
    ) -> Result<(), WriteError> {
        let (number, first) = match self.state {
            State::First => (0, true),
            State::Next(number) => (number, false),
            State::Done => return Err(WriteError::Finished),
        };
        if position == u64::MAX {
            return Err(WriteError::Position);
        }

        // Bound even an infinite iterator of empty packets. Each end
        // needs a lacing value strictly smaller than 255.
        let mut body = [&[][..]; 255];
        let mut laces = [255; 255];
        let mut segments = 0;
        let mut count = 0;
        let mut bytes = 0;
        for packet in packets {
            if first && count != 0 {
                return Err(WriteError::First);
            }
            let end = segments + packet.len() / 255;
            let lace = laces.get_mut(end).ok_or(WriteError::TooLarge)?;
            *lace = u8::try_from(packet.len() % 255).map_err(|_| WriteError::TooLarge)?;
            segments = end + 1;
            body[count] = packet;
            count += 1;
            bytes += packet.len();
        }
        if count == 0 {
            return Err(WriteError::Empty);
        }
        let length = u8::try_from(segments).map_err(|_| WriteError::TooLarge)?;
        let start = output.len();
        output
            .try_reserve(Header::SIZE + segments + bytes)
            .map_err(|_| WriteError::NoSpace)?;
        output.extend(Header::MARKER);
        let flags = u8::from(first) * Header::FIRST + u8::from(last) * Header::LAST;
        output.extend([0, flags]);
        output.extend(position.to_le_bytes());
        output.extend(self.serial.to_le_bytes());
        output.extend(number.to_le_bytes());
        output.extend([0; 4]);
        output.push(length);
        output.extend_from_slice(&laces[..segments]);
        for packet in &body[..count] {
            output.extend_from_slice(packet);
        }
        let page = &mut output[start..];
        let sum = Sum::add(0, page);
        page[Header::SUM].copy_from_slice(&sum.to_le_bytes());
        self.state = if last {
            State::Done
        } else {
            State::Next(number.wrapping_add(1))
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::{Header, State, Writer};

    #[test]
    fn wrapping_the_counter_does_not_start_a_stream() {
        let mut writer = Writer::new(0);
        writer.state = State::Next(u32::MAX);
        let mut out = Vec::new();
        writer.write([&b"one"[..]], 2, &mut out).unwrap();
        let start = out.len();
        writer.finish([&b"two"[..]], 4, &mut out).unwrap();
        let header = Header::read(&out[start..]).unwrap();
        assert_eq!(header.number, 0);
        assert!(!header.is_first());
        assert!(header.is_last());
    }
}
