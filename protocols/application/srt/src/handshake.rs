//! Handshake control fields and their word-counted extensions.
//! Unknown values remain available in the raw views.

use alloc::string::String;
use alloc::vec::Vec;
use core::net::IpAddr;

use bnb::{bin, bitfield};

use crate::Error;

/// First message and reply in caller-listener mode.
pub const INDUCTION: u32 = 1;
/// Second message and reply in caller-listener mode.
pub const CONCLUSION: u32 = u32::MAX;
/// Version 5 marker in an induction reply's extension field.
pub const MAGIC: u16 = 0x4a17;
/// Handshake request extension.
pub const HSREQ: u16 = 1;
/// Handshake response extension.
pub const HSRSP: u16 = 2;
/// Stream identifier extension.
pub const SID: u16 = 5;

/// Fixed 48-byte part of a handshake control information field.
//~ models ietf-sharabayko-srt#3.2.1
#[bin(big, no_builder)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handshake {
    /// Base protocol version.
    pub version: u32,

    /// Advertised key size field, zero for none.
    pub encryption: u16,

    /// Meaning depends on the phase. In a conclusion this is a bitmask.
    pub extension: u16,

    /// Sequence number of the first data packet.
    pub initial: u32,

    /// Maximum transmission unit in bytes.
    pub mtu: u32,

    /// Upper bound on outstanding packets.
    pub window: u32,

    /// Phase such as [`INDUCTION`] or [`CONCLUSION`], or a rejection code.
    pub kind: u32,

    /// Socket ID carried inside the handshake.
    pub socket: u32,

    /// Opaque listener cookie.
    pub cookie: u32,

    /// Address as stored on the wire, in little-endian 32-bit words.
    pub address: [u8; 16],
}

impl Handshake {
    /// A caller's first message. Supply a fresh nonzero socket ID, a
    /// random 31-bit initial packet number and the local address.
    /// Fields can be changed before encoding with `to_bytes`.
    //~ models ietf-sharabayko-srt#4.3.1.1
    #[must_use]
    pub fn induction(socket: u32, initial: u32, local: IpAddr) -> Self {
        let mut address = [0; 16];
        match local {
            IpAddr::V4(v4) => address[..4].copy_from_slice(&v4.octets()),
            IpAddr::V6(v6) => address = v6.octets(),
        }
        reverse_words(&mut address);
        Self {
            version: 4,
            encryption: 0,
            extension: 2,
            initial,
            mtu: 1500,
            window: 8192,
            kind: INDUCTION,
            socket,
            cookie: 0,
            address,
        }
    }

    /// Read the fixed fields, returning any extension bytes unchanged.
    /// Use [`Extension::read`] to walk those bytes.
    ///
    /// # Errors
    /// [`Error::Handshake`] if the fixed fields are truncated.
    pub fn read(payload: &[u8]) -> Result<(Self, &[u8]), Error> {
        let (fixed, rest) = payload.split_at_checked(48).ok_or(Error::Handshake)?;
        let handshake = Self::decode_exact(fixed).map_err(|_| Error::Handshake)?;
        Ok((handshake, rest))
    }
}

/// Version, feature bits and delivery delays in an HSREQ or HSRSP.
//~ models ietf-sharabayko-srt#3.2.1.1
#[bin(big, no_builder)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parameters {
    /// Major, minor and patch, packed as three consecutive octets.
    pub version: u32,

    /// Feature flags as sent by the peer.
    pub flags: u32,

    /// Requested delay for traffic received by this endpoint, in milliseconds.
    pub receive_ms: u16,

    /// Requested delay for traffic sent by this endpoint, in milliseconds.
    pub send_ms: u16,
}

/// An extension header. Length counts complete words after the header.
#[bitfield(u32, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
struct Prefix {
    /// Extension type.
    kind: u16,

    /// Length of the body in four-byte units.
    words: u16,
}

/// One extension, including any padding at the end of its contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extension<'a> {
    /// Request, response, stream identifier or another extension type.
    pub kind: u16,

    /// Complete body in wire order, excluding the type and word count.
    pub data: &'a [u8],
}

impl<'a> Extension<'a> {
    /// Walk a handshake tail in wire order. A truncated header or body
    /// yields one [`Error::Extension`] and ends iteration.
    pub fn read(mut bytes: &'a [u8]) -> impl Iterator<Item = Result<Self, Error>> + Clone + 'a {
        core::iter::from_fn(move || {
            if bytes.is_empty() {
                return None;
            }
            let Some((word, rest)) = bytes.split_first_chunk() else {
                bytes = &[];
                return Some(Err(Error::Extension));
            };
            let prefix = Prefix::from_bytes(*word);
            let count = usize::from(prefix.words()).checked_mul(4);
            let Some((data, rest)) = count.and_then(|n| rest.split_at_checked(n)) else {
                bytes = &[];
                return Some(Err(Error::Extension));
            };
            bytes = rest;
            Some(Ok(Self {
                kind: prefix.kind(),
                data,
            }))
        })
    }

    /// Append the type, size and exact body to an existing handshake.
    ///
    /// # Errors
    /// The length must be a whole number of words that fits in sixteen
    /// bits. The output is unchanged on failure.
    pub fn append(&self, output: &mut Vec<u8>) -> Result<(), Error> {
        if self.data.len() % 4 != 0 {
            return Err(Error::Extension);
        }
        let words = u16::try_from(self.data.len() / 4).map_err(|_| Error::Extension)?;
        output
            .try_reserve(4 + self.data.len())
            .map_err(|_| Error::Capacity)?;
        output.extend_from_slice(
            &Prefix::new()
                .with_kind(self.kind)
                .with_words(words)
                .to_bytes(),
        );
        output.extend_from_slice(self.data);
        Ok(())
    }

    /// Read a nonempty UTF-8 stream name, removing at most three padding bytes.
    /// The raw extension remains available for other conventions.
    ///
    /// # Errors
    /// Reject a different type, invalid padding, embedded NUL, invalid UTF-8
    /// or a body exceeding 512 bytes.
    //~ models ietf-sharabayko-srt#3.2.1.3
    pub fn stream_id(&self) -> Result<String, Error> {
        if self.kind != SID || self.data.len() > 512 || self.data.len() % 4 != 0 {
            return Err(Error::StreamId);
        }
        let mut text = self.data.to_vec();
        reverse_words(&mut text);
        if let Some(end) = text.iter().position(|&b| b == 0) {
            if text.len() - end > 3 || text[end..].iter().any(|&b| b != 0) {
                return Err(Error::StreamId);
            }
            text.truncate(end);
        }
        if text.is_empty() {
            return Err(Error::StreamId);
        }
        String::from_utf8(text).map_err(|_| Error::StreamId)
    }

    /// Append a stream identifier with zero padding and little-endian words.
    ///
    /// # Errors
    /// Requires 1 to 512 bytes without NUL. Allocation failure leaves
    /// the caller's output unchanged.
    //~ models ietf-sharabayko-srt#3.2.1.3
    pub fn append_stream_id(name: &str, output: &mut Vec<u8>) -> Result<(), Error> {
        Self::validate_stream_id(name)?;
        let mut storage = [0; 512];
        let data = &mut storage[..name.len().next_multiple_of(4)];
        data[..name.len()].copy_from_slice(name.as_bytes());
        reverse_words(data);
        Extension { kind: SID, data }.append(output)
    }

    /// Validate without allocating a packet or opening a transport.
    pub(crate) fn validate_stream_id(name: &str) -> Result<(), Error> {
        if name.is_empty() || name.len() > 512 || name.as_bytes().contains(&0) {
            return Err(Error::StreamId);
        }
        Ok(())
    }
}

fn reverse_words(bytes: &mut [u8]) {
    for word in bytes.chunks_exact_mut(4) {
        word.reverse();
    }
}
