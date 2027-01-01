//! Compound RTCP from one active source with no reception blocks.

use alloc::vec::Vec;
use core::{mem, time::Duration};

use bnb::{BitEncode, BitError, BitWriter, Sink, bin, bitfield, u2, u5};

use crate::{Error, Sender};

/// Version, padding and the packet-specific item count.
#[bitfield(u8, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
struct Flags {
    /// Protocol version.
    version: u2,

    /// Whether this packet ends with RTCP padding.
    padding: bool,

    /// Reception blocks in SR, chunks in SDES or sources in BYE.
    count: u5,
}

/// Each packet here starts with the common header and one source ID.
#[bin(big, no_builder)]
struct Source {
    /// Version two, no padding, and the packet-specific count.
    flags: Flags,

    /// Control packet type.
    kind: u8,

    /// Number of 32-bit words after the first word of this packet.
    length: u16,

    /// Source of this report, description or goodbye.
    ssrc: u32,
}

/// A sender report and source description for one active synchronization
/// source. Use [`Sender::report`] to borrow its current counters. A final
/// compound packet may also carry [`Self::goodbye`].
#[derive(Clone, Copy, Debug)]
//~ models rfc3550#6.4.1
pub struct SenderReport<'a> {
    /// Source and confirmed transmission counters at report time.
    sender: &'a Sender,

    /// Instant of the report in 32.32 NTP format.
    ntp: u64,

    /// The same instant on the source's RTP clock.
    timestamp: u32,

    /// UTF-8 source description, at most 255 bytes.
    cname: &'a str,

    /// Append a BYE packet for this SSRC.
    goodbye: bool,
}

impl Sender {
    /// Report on an active source that receives no RTP data. Only use this
    /// after sending media within the last two reporting intervals. Inactive
    /// participants use receiver reports instead.
    ///
    /// Supply the NTP time of the report and the RTP clock at that same
    /// instant, including its initial random offset. Keep the canonical
    /// name stable throughout the session (RFC 7022 §4.2).
    ///
    /// # Errors
    /// The canonical name must occupy 1 to 255 UTF-8 bytes.
    pub fn report<'a>(
        &'a self,
        ntp: u64,
        timestamp: u32,
        cname: &'a str,
    ) -> Result<SenderReport<'a>, Error> {
        if !(1..=255).contains(&cname.len()) {
            return Err(Error::CnameLength(cname.len()));
        }
        Ok(SenderReport {
            sender: self,
            ntp,
            timestamp,
            cname,
            goodbye: false,
        })
    }
}

const SR_BYTES: usize = 28;
const BYE_BYTES: usize = 8;

impl SenderReport<'_> {
    /// Convert time since the Unix epoch to NTP seconds and a binary
    /// fraction rounded down. The 32-bit seconds field wraps in 2036.
    #[must_use]
    //~ models rfc3550#4
    pub fn ntp_from_unix(time: Duration) -> u64 {
        let seconds = time.as_secs().wrapping_add(2_208_988_800);
        let fraction = (u64::from(time.subsec_nanos()) << 32) / 1_000_000_000;
        (seconds << 32) | fraction
    }

    /// Advance a continuously running RTP clock from its initial timestamp
    /// by the given elapsed time. Round down once and wrap at 32 bits.
    #[must_use]
    pub fn rtp_at(initial: u32, ticks_per_second: u32, elapsed: Duration) -> u32 {
        let ticks = elapsed.as_nanos() * u128::from(ticks_per_second) / 1_000_000_000;
        #[expect(clippy::cast_possible_truncation, reason = "RTP keeps the low 32 bits")]
        let low = ticks as u32;
        initial.wrapping_add(low)
    }

    /// End this compound packet with a BYE for this source, without a reason.
    #[must_use]
    //~ models rfc3550#6.6
    pub const fn goodbye(mut self) -> Self {
        self.goodbye = true;
        self
    }

    /// The header, SSRC, one tag and length, UTF-8 bytes and END. Alignment
    /// belongs to the SDES chunk, so the packet's padding flag stays clear.
    //~ models rfc3550#6.5
    fn sdes_len(&self) -> usize {
        (8 + 2 + self.cname.len() + 1).next_multiple_of(4)
    }

    /// Total size in bytes, including the optional goodbye.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        SR_BYTES + self.sdes_len() + if self.goodbye { BYE_BYTES } else { 0 }
    }

    /// Replace the buffer with one complete compound RTCP datagram.
    ///
    /// # Errors
    /// The buffer could not reserve space for the compound packet.
    pub fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        let n = self.encoded_len();
        out.try_reserve(n.saturating_sub(out.len()))
            .map_err(|_| Error::Capacity)?;
        out.clear();
        let mut writer = BitWriter::from_bytes(mem::take(out), <Source as BitEncode>::LAYOUT)
            .map_err(|_| Error::Capacity)?;
        self.encode(&mut writer).map_err(|_| Error::Capacity)?;
        *out = writer.into_bytes();
        debug_assert_eq!(out.len(), n);
        Ok(())
    }

    fn encode(&self, writer: &mut BitWriter) -> Result<(), BitError> {
        let source = |kind, count, bytes| Source {
            flags: Flags::new()
                .with_version(u2::new(2))
                .with_count(u5::new(count)),
            kind,
            length: u16::try_from(bytes / 4 - 1).expect("at most 67 words"),
            ssrc: self.sender.ssrc(),
        };

        source(200, 0, SR_BYTES).bit_encode(writer)?;
        writer.write(self.ntp)?;
        writer.write(self.timestamp)?;
        writer.write(self.sender.packet_count())?;
        writer.write(self.sender.octet_count())?;

        source(202, 1, self.sdes_len()).bit_encode(writer)?;
        writer.write(1_u8)?;
        writer.write(u8::try_from(self.cname.len()).expect("checked CNAME length"))?;
        writer.write_bytes(self.cname.as_bytes())?;
        let zeros = self.sdes_len() - 10 - self.cname.len();
        writer.write_bytes(&[0; 4][..zeros])?;

        if self.goodbye {
            source(203, 1, BYE_BYTES).bit_encode(writer)?;
        }
        Ok(())
    }
}
