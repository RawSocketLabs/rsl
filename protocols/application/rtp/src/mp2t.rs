//! MPEG-2 transport streams carried by RTP.

use alloc::vec::Vec;

use crate::{Error, Header, Packet, Prepared, Sender};

/// One MPEG transport payload in the static RTP/AVP mapping.
///
/// The timestamp is the target transmission time of the first payload byte
/// on a 90 kHz clock synchronized with the program clock. It is independent
/// of the presentation and decoding timestamps inside the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
//~ models rfc2250#2
pub struct Mp2t<'a> {
    /// Scheduled time, modulo 2^32, with a random starting offset.
    pub timestamp: u32,

    /// A jump in the transmission clock. Ordinary wrap is continuous.
    pub discontinuity: bool,

    /// Nonempty run of whole transport packets.
    payload: &'a [u8],
}

impl<'a> Mp2t<'a> {
    /// RTP/AVP payload type for MPEG-2 transport streams.
    //~ models rfc3551#6
    pub const PAYLOAD_TYPE: u8 = 33;

    /// Timestamp ticks per second.
    pub const CLOCK_RATE: u32 = 90_000;

    /// Size of one MPEG transport packet in bytes.
    pub const PACKET_SIZE: usize = 188;

    /// How many transport packets fit in this many bytes of RTP data,
    /// including the fixed RTP header. Subtract network and transport
    /// headers from the path MTU before calling this function.
    #[must_use]
    pub const fn capacity(datagram_bytes: usize) -> usize {
        datagram_bytes.saturating_sub(Header::SIZE) / Self::PACKET_SIZE
    }

    /// Borrow a group of complete transport packets with a continuous clock.
    /// Set [`Self::discontinuity`] for the first packet after a clock jump.
    /// Checks packet boundaries and sync bytes. The container reader can
    /// validate the fields inside each packet.
    ///
    /// # Errors
    /// Rejects an empty or partial group and a missing sync byte at any boundary.
    pub fn new(timestamp: u32, payload: &'a [u8]) -> Result<Self, Error> {
        if payload.is_empty() || payload.len() % Self::PACKET_SIZE != 0 {
            return Err(Error::Mp2tLength(payload.len()));
        }
        for (index, packet) in payload.chunks_exact(Self::PACKET_SIZE).enumerate() {
            if packet[0] != 0x47 {
                return Err(Error::Mp2tSync(index * Self::PACKET_SIZE));
            }
        }
        Ok(Self {
            timestamp,
            discontinuity: false,
            payload,
        })
    }

    /// Check an RTP v2 packet and borrow its MPEG transport payload.
    ///
    /// # Errors
    /// Returns the error from [`Packet::check_v2`] or [`Self::new`],
    /// or a payload type different from 33.
    pub fn read(packet: &Packet<'a>) -> Result<Self, Error> {
        packet.check_v2()?;
        if packet.header.payload_type != Self::PAYLOAD_TYPE {
            return Err(Error::UnexpectedPayloadType {
                expected: Self::PAYLOAD_TYPE,
                actual: packet.header.payload_type,
            });
        }
        let mut group = Self::new(packet.header.timestamp, packet.payload)?;
        group.discontinuity = packet.header.marker;
        Ok(group)
    }

    /// The transport bytes without RTP framing, in their original order.
    #[must_use]
    pub const fn bytes(self) -> &'a [u8] {
        self.payload
    }

    /// Iterate over individual transport packets without copying them.
    pub fn packets(self) -> impl ExactSizeIterator<Item = &'a [u8]> + DoubleEndedIterator {
        self.payload.chunks_exact(Self::PACKET_SIZE)
    }

    /// Write one complete RTP packet to reusable storage. Only a call to
    /// [`Prepared::sent`] will consume the sequence number.
    ///
    /// # Errors
    /// If the payload length exceeds a 32-bit octet count or the buffer
    /// cannot hold the complete packet.
    //~ models rfc2250#2.1
    pub fn prepare<'b>(
        self,
        sender: &'b mut Sender,
        out: &'b mut Vec<u8>,
    ) -> Result<Prepared<'b>, Error> {
        sender.prepare(
            Self::PAYLOAD_TYPE,
            self.timestamp,
            self.discontinuity,
            &[],
            self.payload,
            out,
        )
    }
}
