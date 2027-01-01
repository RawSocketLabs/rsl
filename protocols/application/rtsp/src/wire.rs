//! Framing on a reliable byte stream.

use bnb::bitfield;

use crate::{Error, MAX_HEAD, Message};

/// Network-order interleaved header, with no trailing line break.
#[bitfield(u32, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
struct Prefix {
    /// ASCII dollar sign.
    marker: u8,

    /// Transport channel negotiated by SETUP.
    channel: u8,

    /// Length of the payload only.
    length: u16,
}

/// Exactly one interleaved protocol data unit.
//~ models rfc2326#10.12
//~ models rfc7826#14
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Frame<'a> {
    /// Channel number on this connection.
    pub channel: u8,

    /// One complete packet, including its own protocol headers.
    pub data: &'a [u8],
}

impl Frame<'_> {
    /// Write this prefix followed immediately by [`Self::data`].
    ///
    /// # Errors
    /// [`Error::FrameTooLong`] for a payload longer than 65,535 bytes.
    pub fn prefix(&self) -> Result<[u8; 4], Error> {
        let length = u16::try_from(self.data.len()).map_err(|_| Error::FrameTooLong)?;
        Ok(Prefix::new()
            .with_marker(b'$')
            .with_channel(self.channel)
            .with_length(length)
            .to_bytes())
    }
}

/// A complete control message or one interleaved packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Item<'a> {
    /// Request or response with its body.
    Message(Message<'a>),

    /// Binary packet on one channel.
    Frame(Frame<'a>),
}

impl<'a> Item<'a> {
    /// Borrow the first item and return all unconsumed bytes. Leading
    /// empty lines are skipped. For fragmented reads, [`crate::Decoder`]
    /// avoids rescanning an incomplete head.
    ///
    /// # Errors
    /// [`Error::Incomplete`] for a short prefix. Other errors indicate
    /// an invalid message or a size limit. No recovery boundary is assumed.
    pub fn parse(mut input: &'a [u8]) -> Result<(Self, &'a [u8]), Error> {
        while let Some(rest) = input.strip_prefix(b"\r\n") {
            input = rest;
        }
        let head = if input.first() == Some(&b'$') {
            4
        } else {
            let prefix = &input[..input.len().min(MAX_HEAD)];
            match prefix.windows(4).position(|w| w == b"\r\n\r\n") {
                Some(i) => i + 4,
                None if prefix.len() == MAX_HEAD => return Err(Error::HeadTooLong),
                None => return Err(Error::Incomplete),
            }
        };
        let (bytes, rest) = input.split_at_checked(head).ok_or(Error::Incomplete)?;
        let (mut item, count) = Self::head(bytes)?;
        let (body, rest) = rest.split_at_checked(count).ok_or(Error::Incomplete)?;
        match &mut item {
            Self::Frame(f) => f.data = body,
            Self::Message(m) => m.body = body,
        }
        Ok((item, rest))
    }

    /// Decode a complete prefix and return the payload size.
    pub(super) fn head(bytes: &'a [u8]) -> Result<(Self, usize), Error> {
        if bytes.first() == Some(&b'$') {
            let prefix = Prefix::from_bytes(bytes.try_into().map_err(|_| Error::Incomplete)?);
            let frame = Frame {
                channel: prefix.channel(),
                data: &[],
            };
            Ok((Self::Frame(frame), usize::from(prefix.length())))
        } else {
            let (msg, bytes) = Message::head(bytes)?;
            Ok((Self::Message(msg), bytes))
        }
    }
}
