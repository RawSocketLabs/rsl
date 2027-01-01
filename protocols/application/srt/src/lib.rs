#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod caller;
mod feedback;
pub mod handshake;
mod sender;
mod window;
mod wire;

use alloc::vec::Vec;
use core::fmt;

pub use caller::{Call, Caller, Connection};
pub use feedback::{Ack, Loss, Measurements, Rates};
pub use sender::Sender;

/// Packet and session errors. No session policy is applied while reading a header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// Fewer than sixteen bytes remain in the datagram.
    Header,

    /// A field cannot fit in the indicated number of bits.
    Width(&'static str, u8),

    /// The acknowledgment has no defined layout at this size.
    AckSize(usize),

    /// A loss entry is missing a word or a range ends in a second range marker.
    LossList,

    /// Fewer than 48 bytes of the handshake control field are present.
    Handshake,

    /// Missing extension bytes or a size that cannot be encoded in words.
    Extension,

    /// Not an unambiguous, nonempty UTF-8 stream name of at most 512 bytes.
    StreamId,

    /// A caller setting or listener response cannot be used by a live sender.
    Negotiation(&'static str),

    /// The listener declined the call, preserving its rejection code.
    Rejected(u32),

    /// A live message must fit into exactly one data packet.
    Payload {
        /// Attempted size in bytes.
        bytes: usize,

        /// Negotiated maximum payload in bytes.
        limit: usize,
    },

    /// The oldest pending packet timed out without an acknowledgment.
    Expired,

    /// The listener ended the session.
    Shutdown,

    /// The listener reported an error.
    Peer(u32),

    /// The requested packet buffer cannot be allocated.
    Capacity,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Header => f.write_str("incomplete SRT header"),
            Self::Width(field, bits) => write!(f, "SRT {field} exceeds {bits} bits"),
            Self::AckSize(n) => write!(f, "unexpected SRT acknowledgement length of {n} bytes"),
            Self::LossList => f.write_str("incomplete or invalid SRT loss list"),
            Self::Handshake => f.write_str("incomplete SRT handshake"),
            Self::Extension => f.write_str("invalid SRT extension length"),
            Self::StreamId => {
                f.write_str("expected an SRT stream name of 1 to 512 UTF-8 bytes without NUL")
            }
            Self::Negotiation(reason) => write!(f, "cannot start SRT delivery ({reason})"),
            Self::Rejected(code) => write!(f, "SRT listener rejected the call with code {code}"),
            Self::Payload { bytes, limit } => {
                write!(f, "SRT message of {bytes} bytes outside 1..={limit}")
            }
            Self::Expired => f.write_str("SRT receiver did not acknowledge media in time"),
            Self::Shutdown => f.write_str("SRT listener closed the connection"),
            Self::Peer(code) => write!(f, "SRT listener reported error {code}"),
            Self::Capacity => f.write_str("could not reserve space for the SRT packet"),
        }
    }
}

impl core::error::Error for Error {}

/// Position of this packet within a message.
//~ models ietf-sharabayko-srt#3.1
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Position {
    /// Neither boundary.
    Middle = 0,

    /// End of a split message.
    Last = 1,

    /// Beginning of a split message.
    First = 2,

    /// Complete message.
    Single = 3,
}

/// Type numbers for the control header. Other values are retained as received.
//~ models ietf-sharabayko-srt#3.2
pub mod control {
    /// Establish or reject a connection.
    pub const HANDSHAKE: u16 = 0;
    /// Confirm that the connection is still active.
    pub const KEEP_ALIVE: u16 = 1;
    /// Cumulative acknowledgment, optionally with receiver measurements.
    pub const ACK: u16 = 2;
    /// List of missing packet numbers.
    pub const NAK: u16 = 3;
    /// Reserved congestion warning.
    pub const CONGESTION: u16 = 4;
    /// End the connection.
    pub const SHUTDOWN: u16 = 5;
    /// Acknowledge one full ACK.
    pub const ACK_ACK: u16 = 6;
    /// Stop waiting for the specified message.
    pub const DROP_REQUEST: u16 = 7;
    /// Error reported by a peer.
    pub const PEER_ERROR: u16 = 8;
    /// Subtype identifies a user-defined message.
    pub const USER: u16 = 0x7fff;
}

/// The first two words of the header. The choice of variant supplies bit 31.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Header {
    /// A fragment or a complete message.
    Data {
        /// Packet number in the 31-bit sequence space.
        sequence: u32,

        /// Boundaries of this message.
        position: Position,

        /// Whether to deliver the message in order.
        ordered: bool,

        /// Two-bit key selector. Zero marks cleartext.
        key: u8,

        /// A repeated transmission of a prior packet.
        retransmitted: bool,

        /// The 26-bit identifier shared by packets of one message.
        message: u32,
    },

    /// A transport control message.
    Control {
        /// Fifteen-bit type. See [`control`].
        kind: u16,

        /// Type-specific subtype, including any reserved value.
        subtype: u16,

        /// The complete type-specific information word.
        info: u32,
    },
}

/// A single SRT datagram without the UDP or IP headers.
//~ models ietf-sharabayko-srt#3
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet<'a> {
    /// Data fields or control fields.
    pub header: Header,

    /// Microseconds on the sender's wrapping 32-bit clock.
    pub timestamp: u32,

    /// Peer socket identifier, or zero on an initial request.
    pub destination: u32,

    /// Complete data payload or control information field.
    pub payload: &'a [u8],
}

impl<'a> Packet<'a> {
    /// Both packet kinds have the same fixed header length.
    pub const HEADER_LEN: usize = 16;

    /// Start a single-packet, unordered, unencrypted live message.
    #[must_use]
    pub const fn data(
        sequence: u32,
        message: u32,
        timestamp: u32,
        destination: u32,
        payload: &'a [u8],
    ) -> Self {
        Self {
            header: Header::Data {
                sequence,
                position: Position::Single,
                ordered: false,
                key: 0,
                retransmitted: false,
                message,
            },
            timestamp,
            destination,
            payload,
        }
    }

    /// Start a control packet with a zero subtype.
    #[must_use]
    pub const fn control(
        kind: u16,
        info: u32,
        timestamp: u32,
        destination: u32,
        payload: &'a [u8],
    ) -> Self {
        Self {
            header: Header::Control {
                kind,
                subtype: 0,
                info,
            },
            timestamp,
            destination,
            payload,
        }
    }

    /// Borrow one complete UDP payload. The fixed header does not imply a
    /// particular interpretation of the trailing bytes.
    ///
    /// # Errors
    /// [`Error::Header`] if the header is truncated.
    pub fn decode(datagram: &'a [u8]) -> Result<Self, Error> {
        let (head, payload) = datagram.split_first_chunk().ok_or(Error::Header)?;
        Ok(wire::read(*head, payload))
    }

    /// Emit the header alone, ready to be sent directly before the payload.
    ///
    /// # Errors
    /// [`Error::Width`] when a numeric field would be truncated.
    pub fn prefix(&self) -> Result<[u8; Packet::HEADER_LEN], Error> {
        wire::write(self)
    }

    /// Replace a reusable buffer with one complete datagram.
    ///
    /// # Errors
    /// Invalid field widths or insufficient capacity leave the output unchanged.
    pub fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        let prefix = self.prefix()?;
        let size = Self::HEADER_LEN
            .checked_add(self.payload.len())
            .ok_or(Error::Capacity)?;
        out.try_reserve(size.saturating_sub(out.len()))
            .map_err(|_| Error::Capacity)?;
        out.clear();
        out.extend_from_slice(&prefix);
        out.extend_from_slice(self.payload);
        Ok(())
    }
}
