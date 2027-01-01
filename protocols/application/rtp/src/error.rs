//! Packet boundary and field errors.

use core::fmt;

/// Why an RTP or RTCP packet cannot be read, written or accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The fixed header needs twelve bytes.
    Header,

    /// The declared contributing sources do not fit in the datagram.
    Sources,

    /// The extension header or its declared data is cut short.
    Extension,

    /// The count is missing, zero or inconsistent, or the v2 padding check failed.
    Padding,

    /// The version is too wide or the v2 check saw a different one.
    Version(u8),

    /// The payload type is wider than seven bits.
    PayloadType(u8),

    /// This payload type conflicts with the RTCP report range when marked.
    ReservedPayloadType(u8),

    /// The packet does not use the required payload mapping.
    UnexpectedPayloadType {
        /// Mapping selected by the caller.
        expected: u8,

        /// Number in the packet.
        actual: u8,
    },

    /// Payload length is zero or not a whole number of transport packets.
    Mp2tLength(usize),

    /// Missing transport sync byte at this offset from the start of the payload.
    Mp2tSync(usize),

    /// The mixer supplied more than fifteen contributing sources.
    SourceCount(usize),

    /// Extension byte count is not a whole number of words fitting in 16 bits.
    ExtensionSize(usize),

    /// Missing or inconsistent framing for a single complete AAC-hbr frame.
    AacHeader,

    /// A raw AAC access unit is empty or too long for the 13-bit AU-size.
    AacLength(usize),

    /// The RTP datagram budget cannot carry the complete AAC frame.
    AacBudget(u16),

    /// Missing NAL header or fragment header.
    H264Header,

    /// A NAL or packet type outside the non-interleaved mapping.
    H264Type(u8),

    /// Invalid aggregation indicator or member at this RTP payload offset.
    H264Aggregate(usize),

    /// A fragmentation unit has both start and end set.
    H264Fragment,

    /// The RTP datagram budget cannot carry this NAL or a fragment.
    H264Budget(u16),

    /// A continuation or end does not match the preceding FU-A sequence.
    H264Continuation,

    /// A complete or reconstructed NAL would exceed this byte limit.
    H264Limit(usize),

    /// The sender's canonical name must take 1 through 255 UTF-8 bytes.
    CnameLength(usize),

    /// The packet length overflowed or its storage could not be reserved.
    Capacity,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Header => f.write_str("incomplete RTP header"),
            Self::Sources => f.write_str("incomplete RTP contributing source list"),
            Self::Extension => f.write_str("incomplete RTP header extension"),
            Self::Padding => f.write_str("invalid RTP padding"),
            Self::Version(value) => write!(f, "unexpected RTP version {value}"),
            Self::PayloadType(value) => write!(f, "RTP payload type {value} exceeds 127"),
            Self::ReservedPayloadType(value) => write!(
                f,
                "RTP payload type {value} is reserved for control traffic"
            ),
            Self::UnexpectedPayloadType { expected, actual } => {
                write!(f, "expected RTP payload type {expected}, got {actual}")
            }
            Self::Mp2tLength(n) => {
                write!(f, "MP2T needs a positive multiple of 188 bytes, got {n}")
            }
            Self::Mp2tSync(at) => write!(f, "missing MPEG-TS sync byte at payload offset {at}"),
            Self::SourceCount(n) => {
                write!(f, "{n} RTP contributing sources exceed the limit of 15")
            }
            Self::ExtensionSize(n) => {
                write!(f, "{n} bytes do not fit the RTP extension word count")
            }
            Self::AacHeader => f.write_str("expected one complete marked AAC-hbr frame"),
            Self::AacLength(n) => write!(f, "AAC-hbr needs 1 to 8191 frame bytes, got {n}"),
            Self::AacBudget(n) => write!(f, "{n} bytes cannot carry the complete AAC-hbr packet"),
            Self::H264Header => f.write_str("incomplete H.264 payload header"),
            Self::H264Type(kind) => {
                write!(f, "unexpected H.264 type {kind} in non-interleaved mode")
            }
            Self::H264Aggregate(at) => write!(f, "invalid H.264 STAP-A at payload offset {at}"),
            Self::H264Fragment => f.write_str("H.264 FU-A cannot both start and end a NAL"),
            Self::H264Budget(n) => {
                write!(f, "{n} bytes cannot carry the H.264 packet or a fragment")
            }
            Self::H264Continuation => f.write_str("H.264 fragment has no matching predecessor"),
            Self::H264Limit(n) => write!(f, "H.264 NAL unit exceeds the limit of {n} bytes"),
            Self::CnameLength(n) => write!(f, "RTCP CNAME must have 1 to 255 bytes, got {n}"),
            Self::Capacity => f.write_str("RTP packet is too large for its output buffer"),
        }
    }
}

impl core::error::Error for Error {}
