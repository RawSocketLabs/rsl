//! Send one complete NAL as a single packet or consecutive fragments.

use alloc::vec::Vec;

use bnb::u5;

use super::{FU_A, Fragment, H264, Indicator, nal_header};
use crate::{Error, Header, Packet, Prepared, Sender};

/// Packets of one NAL unit in non-interleaved mode. The sender stays
/// borrowed so packets of another NAL cannot be inserted between fragments.
#[derive(Debug)]
pub struct H264Packets<'a> {
    /// Source whose sequence and counters advance only on confirmation.
    sender: &'a mut Sender,

    /// Payload mapping negotiated by this session.
    payload_type: u8,

    /// Sampling instant of this access unit, in 90 kHz ticks.
    timestamp: u32,

    /// NAL header and content, with no Annex B start code or length.
    nal: &'a [u8],

    /// Index of the first byte that has not yet been sent.
    offset: usize,

    /// Maximum payload bytes including any FU header.
    limit: usize,

    /// Whether the final packet completes the access unit.
    ends_access_unit: bool,
}

impl Sender {
    /// Packetize one H.264 NAL unit. Pass its header and content, without
    /// a length or start code. Call in decoding order and supply the
    /// sampling timestamp, which may move backwards for reordered pictures.
    /// Set `ends_access_unit` only for the last NAL of the access unit.
    ///
    /// The session assigns `payload_type`, typically in 96 through 127.
    /// `datagram_bytes` includes the 12-byte RTP header, excluding IP and UDP.
    /// Fragmentation requires space for two FU bytes and at least one data byte.
    ///
    /// # Errors
    /// Invalid RTP type, missing or unsupported NAL header or insufficient budget.
    //~ models rfc6184#6.3
    pub fn h264<'a>(
        &'a mut self,
        payload_type: u8,
        timestamp: u32,
        nal: &'a [u8],
        ends_access_unit: bool,
        datagram_bytes: u16,
    ) -> Result<H264Packets<'a>, Error> {
        nal_header(nal)?;
        Packet::new(
            Header::new(payload_type, self.next_sequence(), timestamp, self.ssrc()),
            &[],
        )
        .check_v2()?;
        let limit = usize::from(datagram_bytes).saturating_sub(Header::SIZE);
        if nal.len() > limit && datagram_bytes < H264::MIN_DATAGRAM_BYTES {
            return Err(Error::H264Budget(datagram_bytes));
        }
        Ok(H264Packets {
            sender: self,
            payload_type,
            timestamp,
            nal,
            offset: 0,
            limit,
            ends_access_unit,
        })
    }
}

impl H264Packets<'_> {
    /// Bytes of the original NAL covered by confirmed datagrams. Count the
    /// NAL header once, even when fragmented. RTP and FU headers contribute
    /// nothing. Use this position before [preparing](Self::prepare) a packet
    /// to pace transmission by byte offset. Dropping an unconfirmed packet
    /// leaves the position unchanged.
    #[must_use]
    pub const fn position(&self) -> usize {
        self.offset
    }

    /// Prepare the next packet, or return `None` after the last confirmed
    /// send. Abandoning a [`Prepared`] packet leaves this cursor in place.
    /// Abandoning the packetizer itself discards any remaining fragments.
    ///
    /// # Errors
    /// The datagram buffer cannot reserve enough space.
    //~ models rfc6184#5.8
    pub fn prepare<'b>(&'b mut self, out: &'b mut Vec<u8>) -> Result<Option<Prepared<'b>>, Error> {
        if self.offset == self.nal.len() {
            return Ok(None);
        }
        let prefix;
        let (head, range) = if self.nal.len() <= self.limit {
            (&[][..], 0..self.nal.len())
        } else {
            // Both FU bytes replace the NAL header. Send only data from
            // position one onward, including when retrying the first FU.
            let start = self.offset.max(1);
            let end = start + (self.nal.len() - start).min(self.limit - 2);
            let nal = Indicator::from_raw(self.nal[0]);
            let fragment = Fragment::new()
                .with_start(self.offset == 0)
                .with_end(end == self.nal.len())
                .with_kind(nal.kind());
            prefix = [nal.with_kind(u5::new(FU_A)).to_raw(), fragment.to_raw()];
            (&prefix[..], start..end)
        };
        let end = range.end;
        let packet = self.sender.prepare(
            self.payload_type,
            self.timestamp,
            self.ends_access_unit && end == self.nal.len(),
            head,
            &self.nal[range],
            out,
        )?;
        Ok(Some(packet.advancing(&mut self.offset, end)))
    }
}
