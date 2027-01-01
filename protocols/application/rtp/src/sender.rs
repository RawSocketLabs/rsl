//! Per-source sequence numbers and the counters in sender reports.

use alloc::vec::Vec;

use crate::{Error, Header, Packet};

/// One RTP synchronization source. Prepare a datagram with the payload
/// format, transmit it, then call [`Prepared::sent`] to advance the sequence.
///
/// A new source starts new counters. The caller supplies random identifiers
/// and transmission times and handles source collisions.
#[derive(Debug)]
//~ models rfc3550#6.4.1
pub struct Sender {
    /// Identifier shared by this source's payloads.
    ssrc: u32,

    /// Sequence number to put on the next outgoing packet.
    sequence: u16,

    /// Number of RTP media packets actually sent, modulo 2^32.
    packets: u32,

    /// Payload octets actually sent, modulo 2^32.
    octets: u32,
}

impl Sender {
    /// Start a source with an independently randomized SSRC and first sequence number.
    #[must_use]
    pub const fn new(ssrc: u32, first_sequence: u16) -> Self {
        Self {
            ssrc,
            sequence: first_sequence,
            packets: 0,
            octets: 0,
        }
    }

    /// Synchronization source identifier.
    #[must_use]
    pub const fn ssrc(&self) -> u32 {
        self.ssrc
    }

    /// Sequence number of the next packet to send.
    #[must_use]
    pub const fn next_sequence(&self) -> u16 {
        self.sequence
    }

    /// RTP packets sent by this source, modulo 2^32.
    #[must_use]
    pub const fn packet_count(&self) -> u32 {
        self.packets
    }

    /// Payload bytes sent by this source, excluding headers and padding, modulo 2^32.
    #[must_use]
    pub const fn octet_count(&self) -> u32 {
        self.octets
    }

    /// Stage one complete, already framed RTP payload with a fixed v2 header.
    /// The session chooses the payload type, timestamp and marker. The caller
    /// checks the payload format and allows [`Header::SIZE`] bytes in addition
    /// to the payload in its transport budget. This does no fragmentation.
    ///
    /// Dropping the result leaves the sequence and counters unchanged. Call
    /// [`Prepared::sent`] only after sending the whole datagram.
    ///
    /// # Errors
    /// Rejects reserved or unrepresentable payload types and packets too
    /// large to store or count. On failure the buffer contents are unchanged.
    //~ models rfc3550#5.1
    pub fn prepare_payload<'a>(
        &'a mut self,
        payload_type: u8,
        timestamp: u32,
        marker: bool,
        payload: &[u8],
        out: &'a mut Vec<u8>,
    ) -> Result<Prepared<'a>, Error> {
        self.prepare(payload_type, timestamp, marker, &[], payload, out)
    }

    pub(crate) fn prepare<'a>(
        &'a mut self,
        payload_type: u8,
        timestamp: u32,
        marker: bool,
        prefix: &[u8],
        payload: &[u8],
        out: &'a mut Vec<u8>,
    ) -> Result<Prepared<'a>, Error> {
        let header = Header::new(payload_type, self.sequence, timestamp, self.ssrc).marked(marker);
        let length = prefix
            .len()
            .checked_add(payload.len())
            .ok_or(Error::Capacity)?;
        let octets = u32::try_from(length).map_err(|_| Error::Capacity)?;
        let packet = Packet::new(header, prefix);
        packet.check_v2()?;

        // Reserve the whole datagram before serializing the fixed header
        // and any payload prefix. Copy the borrowed media once.
        let n = Header::SIZE.checked_add(length).ok_or(Error::Capacity)?;
        out.try_reserve(n.saturating_sub(out.len()))
            .map_err(|_| Error::Capacity)?;
        packet.write(out)?;
        out.extend_from_slice(payload);
        Ok(Prepared {
            sender: self,
            bytes: out,
            octets,
            advance: None,
        })
    }
}

/// A complete datagram in the caller's buffer. Retry using [`Self::bytes`]
/// as many times as necessary. Dropping this value abandons the attempt
/// without advancing the source.
#[derive(Debug)]
#[must_use = "send the bytes and call sent() on success"]
pub struct Prepared<'a> {
    /// Sequence and counters remain unchanged until the driver confirms success.
    sender: &'a mut Sender,

    /// Serialized packet, including the header.
    bytes: &'a [u8],

    /// Number of bytes to add to the sender's octet count.
    octets: u32,

    /// A packetizer's cursor and its next position after successful delivery.
    advance: Option<(&'a mut usize, usize)>,
}

impl<'a> Prepared<'a> {
    pub(crate) fn advancing(mut self, cursor: &'a mut usize, next: usize) -> Self {
        self.advance = Some((cursor, next));
        self
    }

    /// The data for one complete datagram.
    #[must_use]
    pub const fn bytes(&self) -> &[u8] {
        self.bytes
    }

    /// Inspect the source while this packet is pending. A control report
    /// made through this view counts only earlier, confirmed datagrams.
    #[must_use]
    pub const fn sender(&self) -> &Sender {
        self.sender
    }

    /// Confirm successful transmission exactly once.
    pub fn sent(self) {
        if let Some((cursor, next)) = self.advance {
            *cursor = next;
        }
        self.sender.sequence = self.sender.sequence.wrapping_add(1);
        self.sender.packets = self.sender.packets.wrapping_add(1);
        self.sender.octets = self.sender.octets.wrapping_add(self.octets);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sender_report_counters_wrap_independently_of_the_sequence() {
        let mut sender = Sender::new(23, 44);
        sender.packets = u32::MAX;
        sender.octets = u32::MAX - 2;
        let mut out = Vec::new();
        sender.report(0, 0, "a").unwrap().write(&mut out).unwrap();
        assert_eq!(&out[20..24], &u32::MAX.to_be_bytes());
        assert_eq!(&out[24..28], &(u32::MAX - 2).to_be_bytes());
        sender
            .prepare(96, 0, false, &[], &[7; 5], &mut out)
            .unwrap()
            .sent();
        assert_eq!(sender.next_sequence(), 45);
        assert_eq!(sender.packet_count(), 0);
        assert_eq!(sender.octet_count(), 2);
    }
}
