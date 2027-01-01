//! H.264 in decoding order, without interleaving or a decoding order number.

mod assemble;
mod send;

use bnb::{bitfield, u2, u5};

pub use self::assemble::{H264Assembler, H264Units};
pub use self::send::H264Packets;
use crate::{Error, Packet};

/// First byte of a NAL unit, an aggregation packet or a fragment.
#[bitfield(u8, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
//~ models rfc6184#5.3
struct Indicator {
    /// One signals damage.
    forbidden: bool,

    /// Reference importance.
    nri: u2,

    /// NAL unit or RTP payload structure type.
    kind: u5,
}

/// Second byte of an FU-A.
#[bitfield(u8, bits = msb, bytes = big)]
#[derive(Clone, Copy)]
//~ models rfc6184#5.8
struct Fragment {
    /// First fragment of this NAL unit.
    start: bool,

    /// Last fragment of this NAL unit.
    end: bool,

    /// Send as zero and ignore on receipt.
    reserved: bool,

    /// Type of the original NAL unit.
    kind: u5,
}

const STAP_A: u8 = 24;
const FU_A: u8 = 28;

fn nal_header(bytes: &[u8]) -> Result<Indicator, Error> {
    let first = *bytes.first().ok_or(Error::H264Header)?;
    let header = Indicator::from_raw(first);
    match header.kind().value() {
        1..=23 => Ok(header),
        other => Err(Error::H264Type(other)),
    }
}

/// One borrowed H.264 payload in RFC 6184 packetization mode 1.
/// Use the accompanying [`Packet`] for timestamp, sequence and marker.
/// This describes NAL boundaries without parsing slice data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
//~ models rfc6184#6.3
pub enum H264<'a> {
    /// One complete NAL unit including its header.
    Single(&'a [u8]),

    /// Complete NAL units sharing a sampling timestamp.
    StapA(StapA<'a>),

    /// Part of one NAL unit. The first fragment replaces the original
    /// NAL header with two FU bytes. Prepend `header` only once.
    FuA {
        /// Reconstructed NAL header, including the F and NRI fields.
        header: u8,

        /// Whether this fragment starts the NAL unit.
        start: bool,

        /// Whether this fragment completes the NAL unit.
        end: bool,

        /// Bytes after both FU headers. Empty fragments are legal.
        data: &'a [u8],
    },
}

impl<'a> H264<'a> {
    /// H.264 sampling clock, in ticks per second.
    //~ models rfc6184#5.1
    pub const CLOCK_RATE: u32 = 90_000;

    /// Smallest RTP datagram budget that can carry any NAL via
    /// [`Sender::h264`](crate::Sender::h264). This leaves room for a
    /// two-byte FU-A header and at least one byte of fragment data.
    /// A smaller budget can still fit a short unfragmented NAL.
    pub const MIN_DATAGRAM_BYTES: u16 = 15;

    /// Check the RTP packet against the session's H.264 payload type and
    /// borrow a single NAL unit, aggregate or fragment. The receiver ignores
    /// the reserved FU bit. The marker does not establish NAL completeness.
    ///
    /// # Errors
    /// Returns [`Packet::check_v2`] errors, a payload map mismatch, or an
    /// invalid or unsupported mode 1 structure. Keep the raw [`Packet`]
    /// for inspection of other types, reserved values and damaged payloads.
    pub fn read(packet: &Packet<'a>, payload_type: u8) -> Result<Self, Error> {
        packet.check_v2()?;
        if packet.header.payload_type != payload_type {
            return Err(Error::UnexpectedPayloadType {
                expected: payload_type,
                actual: packet.header.payload_type,
            });
        }
        let (&first, body) = packet.payload.split_first().ok_or(Error::H264Header)?;
        let indicator = Indicator::from_raw(first);
        match indicator.kind().value() {
            1..=23 => Ok(Self::Single(packet.payload)),
            STAP_A => StapA::read(indicator, body).map(Self::StapA),
            FU_A => {
                let (&second, data) = body.split_first().ok_or(Error::H264Header)?;
                let fragment = Fragment::from_raw(second);
                if fragment.start() && fragment.end() {
                    return Err(Error::H264Fragment);
                }
                if !(1..=23).contains(&fragment.kind().value()) {
                    return Err(Error::H264Type(fragment.kind().value()));
                }
                Ok(Self::FuA {
                    header: indicator.with_kind(fragment.kind()).to_raw(),
                    start: fragment.start(),
                    end: fragment.end(),
                    data,
                })
            }
            other => Err(Error::H264Type(other)),
        }
    }
}

/// A fully checked single-time aggregation packet. Each member retains its
/// own NAL header and borrows the original RTP payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
//~ models rfc6184#5.7.1
pub struct StapA<'a> {
    /// Length-prefixed NAL units after the aggregate indicator.
    members: &'a [u8],
}

impl<'a> StapA<'a> {
    fn read(indicator: Indicator, members: &'a [u8]) -> Result<Self, Error> {
        if members.is_empty() {
            return Err(Error::H264Aggregate(1));
        }
        let mut rest = members;
        let mut forbidden = false;
        let mut nri = 0;
        while !rest.is_empty() {
            let at = 1 + members.len() - rest.len();
            let (unit, tail) = member(rest).ok_or(Error::H264Aggregate(at))?;
            let first = *unit.first().ok_or(Error::H264Aggregate(at + 2))?;
            let header = Indicator::from_raw(first);

            // Reserved NALs still contribute to the aggregate F and NRI.
            if (24..=29).contains(&header.kind().value()) {
                return Err(Error::H264Aggregate(at + 2));
            }
            forbidden |= header.forbidden();
            nri = nri.max(header.nri().value());
            rest = tail;
        }
        if indicator.forbidden() != forbidden || indicator.nri().value() != nri {
            return Err(Error::H264Aggregate(0));
        }
        Ok(Self { members })
    }

    /// Iterate in decoding order. The size fields and aggregate indicator
    /// are excluded. Neither a start code nor a length precedes each slice.
    /// Reserved units (types 0, 30 and 31) are skipped individually.
    pub fn units(self) -> impl Iterator<Item = &'a [u8]> {
        let mut rest = self.members;
        core::iter::from_fn(move || next_unit(&mut rest))
    }
}

/// Consume checked STAP-A members, ignoring only the reserved NALs.
//~ models rfc6184#5.4
fn next_unit<'a>(members: &mut &'a [u8]) -> Option<&'a [u8]> {
    loop {
        let (unit, tail) = member(members)?;
        *members = tail;
        let kind = Indicator::from_raw(*unit.first()?).kind().value();
        if !matches!(kind, 0 | 30 | 31) {
            return Some(unit);
        }
    }
}

fn member(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let (size, rest) = bytes.split_first_chunk::<2>()?;
    rest.split_at_checked(usize::from(u16::from_be_bytes(*size)))
}
