#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod aac;
mod error;
mod h264;
mod mp2t;
mod report;
mod sender;
mod wire;

use alloc::vec::Vec;

pub use aac::AacHbr;
pub use error::Error;
pub use h264::{H264, H264Assembler, H264Packets, H264Units, StapA};
pub use mp2t::Mp2t;
pub use report::SenderReport;
pub use sender::{Prepared, Sender};

/// The fixed fields of one RTP data packet. The presence bits and CSRC
/// count come from the accompanying [`Packet`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
//~ models rfc3550#5.1
pub struct Header {
    /// Two-bit version, normally 2.
    pub version: u8,

    /// Meaning comes from the payload format.
    pub marker: bool,

    /// Seven-bit payload type, interpreted in the session's profile.
    pub payload_type: u8,

    /// Transmission order, wrapping after 65535.
    pub sequence: u16,

    /// Raw 32-bit timestamp in the payload clock. It may repeat or decrease.
    pub timestamp: u32,

    /// Synchronization source identifier.
    pub ssrc: u32,
}

impl Header {
    /// Bytes before any contributing sources, extension or payload.
    pub const SIZE: usize = 12;

    /// Start an unmarked RTP v2 header. The session supplies the sequence,
    /// timestamp and synchronization source. Choose the initial values
    /// randomly as described in RFC 3550 §§5.1 and 8.
    #[must_use]
    pub const fn new(payload_type: u8, sequence: u16, timestamp: u32, ssrc: u32) -> Self {
        Self {
            version: 2,
            marker: false,
            payload_type,
            sequence,
            timestamp,
            ssrc,
        }
    }

    /// Set the marker as required by the payload format.
    #[must_use]
    pub const fn marked(mut self, marker: bool) -> Self {
        self.marker = marker;
        self
    }
}

/// The single optional header extension. A present, empty extension
/// differs from an absent one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
//~ models rfc3550#5.3.1
pub struct Extension<'a> {
    /// The first 16 bits, interpreted by the profile.
    pub profile: u16,

    /// Whole 32-bit words, excluding the profile and length.
    pub data: &'a [u8],
}

/// A complete RTP data packet, without transport framing.
#[derive(Clone, Copy, Debug)]
pub struct Packet<'a> {
    /// Fields common to every packet.
    pub header: Header,

    /// Contributing sources in the order supplied by the mixer.
    sources: Sources<'a>,

    /// Opaque extension after the contributing sources.
    pub extension: Option<Extension<'a>>,

    /// Media data, without header, extension or padding.
    pub payload: &'a [u8],

    /// Exact trailing padding, including its final count byte. Empty if absent.
    pub padding: &'a [u8],
}

/// Keep the mixer list borrowed in both directions.
#[derive(Clone, Copy, Debug)]
enum Sources<'a> {
    /// Network-order bytes whose length is four times the decoded count.
    Wire(&'a [u8]),

    /// Caller-supplied synchronization source identifiers.
    Ids(&'a [u32]),
}

impl Sources<'_> {
    const fn len(self) -> usize {
        match self {
            Self::Wire(bytes) => bytes.len() / 4,
            Self::Ids(ids) => ids.len(),
        }
    }
}

impl<'a> Packet<'a> {
    /// Pair a header with a payload. Initially there is no mixer list,
    /// extension or padding.
    #[must_use]
    pub const fn new(header: Header, payload: &'a [u8]) -> Self {
        Self {
            header,
            payload,
            sources: Sources::Ids(&[]),
            extension: None,
            padding: &[],
        }
    }

    /// Use up to 15 contributing sources in the given order.
    #[must_use]
    pub const fn with_csrcs(mut self, ids: &'a [u32]) -> Self {
        self.sources = Sources::Ids(ids);
        self
    }

    /// Iterate over the contributing sources, even for an unaligned datagram.
    pub fn csrcs(&self) -> impl ExactSizeIterator<Item = u32> + DoubleEndedIterator + 'a {
        let sources = self.sources;
        (0..sources.len()).map(move |i| match sources {
            Sources::Ids(ids) => ids[i],
            Sources::Wire(bytes) => {
                let word = &bytes[i * 4..][..4];
                u32::from_be_bytes([word[0], word[1], word[2], word[3]])
            }
        })
    }

    /// Split one entire datagram using the RFC 3550 header layout. The
    /// caller delimits the packet. Unknown version and payload numbers
    /// remain available for inspection.
    ///
    /// # Errors
    /// Returns an error for an incomplete header, list or extension,
    /// or if the final count cannot delimit the padding.
    pub fn decode(bytes: &'a [u8]) -> Result<Self, Error> {
        wire::decode(bytes)
    }

    /// Check the common v2 fields and zero-filled padding, including
    /// the initial-source padding check in RFC 3550 Appendix A.1.
    /// A session must separately check its negotiated payload types,
    /// allowed extensions, source and sequence numbers.
    ///
    /// # Errors
    /// Returns an error for an unrepresentable field, a version other
    /// than 2, reserved payload types 72 and 73, nonzero filler, or
    /// padding that leaves no media.
    pub fn check_v2(&self) -> Result<(), Error> {
        self.encoded_len()?;
        if self.header.version != 2 {
            return Err(Error::Version(self.header.version));
        }
        // RFC 3550 §12 reserves both types even when this packet is unmarked.
        if matches!(self.header.payload_type, 72 | 73) {
            return Err(Error::ReservedPayloadType(self.header.payload_type));
        }
        if let Some((_, fill)) = self.padding.split_last() {
            if self.payload.is_empty() || fill.iter().any(|&b| b != 0) {
                return Err(Error::Padding);
            }
        }
        Ok(())
    }

    /// Number of octets in the complete datagram.
    ///
    /// # Errors
    /// Returns an error for a field that cannot fit its wire width, a
    /// nonintegral extension, inconsistent padding or a length overflow.
    pub fn encoded_len(&self) -> Result<usize, Error> {
        wire::size(self)
    }

    /// Replace the contents of `out`, reusing its capacity. Stored version,
    /// payload type, extension and padding octets are preserved exactly.
    ///
    /// # Errors
    /// As for [`Self::encoded_len`], or if the output cannot be allocated.
    /// Invalid fields leave `out` unchanged.
    pub fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        wire::write(self, out)
    }
}
