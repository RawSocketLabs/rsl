//! One complete AAC access unit per RTP packet in high bit-rate mode.

use alloc::vec::Vec;

use bnb::{bitfield, u3, u13};

use crate::{Error, Header, Packet, Prepared, Sender};

/// AU-headers-length followed by exactly one AU-header.
#[bitfield(u32, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
//~ models rfc3640#3.3.6
struct Single {
    /// Length of the AU-header in bits, excluding this count.
    bits: u16,

    /// Number of bytes in the complete access unit.
    size: u13,

    /// AAC-hbr requires an initial AU-Index of zero.
    index: u3,
}

/// A single raw AAC frame for MPEG4-GENERIC in AAC-hbr mode.
///
/// The session supplies `AudioSpecificConfig`, payload type and clock rate.
/// This mapping neither parses the audio nor adds an ADTS header. It excludes
/// aggregation, fragmentation and interleaving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
//~ models rfc3640#3.3.6
pub struct AacHbr<'a> {
    /// Sampling instant on the negotiated RTP clock, including its random offset.
    pub timestamp: u32,

    /// One complete access unit without RTP framing.
    frame: &'a [u8],
}

impl<'a> AacHbr<'a> {
    /// Bytes needed for one datagram with the fixed RTP header, four
    /// bytes of payload framing and an access unit of `size` bytes.
    ///
    /// # Errors
    /// Rejects access units outside 1 through 8191 bytes.
    pub const fn datagram_len(size: usize) -> Result<usize, Error> {
        if size == 0 || size > u13::MAX.value() as usize {
            return Err(Error::AacLength(size));
        }
        Ok(Header::SIZE + 4 + size)
    }

    /// Borrow one raw AAC access unit at the given sampling instant.
    ///
    /// # Errors
    /// Returns the length error from [`Self::datagram_len`].
    pub fn new(timestamp: u32, frame: &'a [u8]) -> Result<Self, Error> {
        Self::datagram_len(frame.len())?;
        Ok(Self { timestamp, frame })
    }

    /// Recover a complete access unit using the session's payload mapping.
    /// This inspects the one-frame subset sent by [`Self::prepare`]. A
    /// general AAC-hbr receiver also needs reassembly and de-interleaving.
    ///
    /// # Errors
    /// Rejects invalid RTP v2 packets, a different payload type, a clear
    /// marker, an unexpected header or a missing, partial or extra frame.
    pub fn read_single(packet: &Packet<'a>, payload_type: u8) -> Result<Self, Error> {
        packet.check_v2()?;
        if packet.header.payload_type != payload_type {
            return Err(Error::UnexpectedPayloadType {
                expected: payload_type,
                actual: packet.header.payload_type,
            });
        }

        let (prefix, frame) = packet
            .payload
            .split_first_chunk::<4>()
            .ok_or(Error::AacHeader)?;
        let header = Single::from_raw(u32::from_be_bytes(*prefix));
        if !packet.header.marker
            || header.bits() != 16
            || header.index().value() != 0
            || usize::from(header.size().value()) != frame.len()
        {
            return Err(Error::AacHeader);
        }
        Self::new(packet.header.timestamp, frame)
    }

    /// Raw frame bytes, excluding both RTP and AU headers.
    #[must_use]
    pub const fn bytes(self) -> &'a [u8] {
        self.frame
    }

    /// Stage one marked datagram within `budget` bytes including the RTP header.
    /// Only [`Prepared::sent`] advances the sequence and report counters.
    ///
    /// # Errors
    /// Rejects a short budget, invalid payload type or insufficient output storage.
    //~ models rfc3640#3.1
    pub fn prepare<'b>(
        self,
        sender: &'b mut Sender,
        payload_type: u8,
        budget: u16,
        out: &'b mut Vec<u8>,
    ) -> Result<Prepared<'b>, Error> {
        if Self::datagram_len(self.frame.len())? > usize::from(budget) {
            return Err(Error::AacBudget(budget));
        }
        let size =
            u13::try_from(self.frame.len()).map_err(|_| Error::AacLength(self.frame.len()))?;
        let prefix = Single::new()
            .with_bits(16)
            .with_size(size)
            .to_raw()
            .to_be_bytes();
        sender.prepare(payload_type, self.timestamp, true, &prefix, self.frame, out)
    }
}
