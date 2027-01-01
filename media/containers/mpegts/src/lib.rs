//! MPEG transport streams, following ITU-T H.222.0 (08/2023).
//!
//! A [`Packet`] borrows one aligned, 188-byte transport packet. It keeps
//! the original bytes, even for null packets or scrambled payloads.
//! [`Continuity`] checks each PID separately as the packets arrive.
//!
//! ```
//! use media_mpegts::{Continuity, Packet, Sequence};
//!
//! let mut bytes = [0xff; Packet::SIZE];
//! bytes[..4].copy_from_slice(&[0x47, 0x41, 0x00, 0x1f]);
//! let packet = Packet::read(&bytes)?;
//! assert_eq!(packet.pid(), 0x100);
//! assert!(packet.starts_unit());
//! assert_eq!(packet.payload(), &bytes[4..]);
//! let mut continuity = Continuity::default();
//! assert_eq!(continuity.check(&packet), Sequence::First);
//! assert_eq!(continuity.check(&packet), Sequence::Duplicate);
//! # Ok::<(), media_mpegts::Error>(())
//! ```
//!
//! A payload unit can span many transport packets and may hold several
//! coded frames. Its start flag alone cannot locate every frame.
//!
//! To find the PID of a program map, follow [`Sections`] on PID zero.
//! Section bytes include the checksum and exclude the pointer and stuffing.
//!
//! ```
//! use media_mpegts::{Continuity, Packet, Section, Sections};
//!
//! let mut bytes = [0xff; Packet::SIZE];
//! bytes[..5].copy_from_slice(&[0x47, 0x40, 0, 0x10, 0]);
//! bytes[5..21].copy_from_slice(&[
//!     0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xf0, 0, 0x2a, 0xb1, 4, 0xb2,
//! ]);
//! let mut history = Continuity::default();
//! let mut sections = Sections::new(Packet::PAT)?;
//! let packet = Packet::read(&bytes)?;
//! let events = sections.push(&packet, history.check(&packet));
//! let [Ok(Section::Association(pat))] = events.as_slice() else { panic!() };
//! assert!(pat.current());
//! let entry = pat.entries().find(|entry| entry.number == 1).unwrap();
//! assert_eq!(entry.pid, 0x1000);
//! sections.finish()?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

mod adaptation;
mod continuity;
mod mux;
mod pes;
mod programs;
mod reader;
mod section;
mod sections;

use core::fmt;

pub use adaptation::{Adaptation, ClockReference};
use bnb::{bitfield, u2, u4, u13};
pub use continuity::{Continuity, Sequence};
pub use mux::{AvcAccessUnit, AvcMuxer, AvcPackets, MuxError};
pub use pes::{Pes, PesEnd, PesError, PesEvent, PesHeader};
pub use programs::{Change, Programs};
pub use reader::{ReadError, Reader, Step};
pub use section::{
    Association, Descriptor, Descriptors, Program, ProgramMap, Section, SectionError, Stream,
};
pub use sections::Sections;

/// The four bytes before the optional adaptation field.
//~ models itu-t-h222-0#2.4.3.2
#[bitfield(u32, bits = msb, bytes = big)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Header {
    /// Synchronization byte.
    sync: u8,

    /// Uncorrected transport error.
    error: bool,

    /// A payload unit starts in this packet.
    start: bool,

    /// Higher priority than other packets with the same PID.
    priority: bool,

    /// Packet identifier.
    pid: u13,

    /// Scrambling control.
    scrambling: u2,

    /// Presence of adaptation field and payload.
    control: u2,

    /// Counter modulo 16.
    counter: u4,
}

/// One transport packet. Only its payload can be scrambled.
//~ models itu-t-h222-0#2.4.3.3
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet<'a> {
    /// All bytes, including stuffing.
    bytes: &'a [u8; Packet::SIZE],

    /// Fixed header in transmission order.
    header: Header,

    /// Parsed within its own length, never borrowing from the payload.
    adaptation: Option<Adaptation<'a>>,
}

impl<'a> Packet<'a> {
    /// Size on the wire, without any external timestamps or parity.
    pub const SIZE: usize = 188;

    /// Program association table.
    pub const PAT: u16 = 0;

    /// Null packets have no meaningful continuity counter.
    pub const NULL: u16 = 0x1fff;

    /// Read a single packet, without searching for synchronization or
    /// interpreting the payload. A transport error or scrambling is
    /// reported on the packet so that the caller can decide what to keep.
    ///
    /// # Errors
    /// If the length, sync byte, adaptation control or adaptation field
    /// prevents reading a complete, well-framed packet.
    pub fn read(bytes: &'a [u8]) -> Result<Self, Error> {
        let bytes: &[u8; Packet::SIZE] = bytes.try_into().map_err(|_| Error::Size(bytes.len()))?;
        let header = Header::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if header.sync() != 0x47 {
            return Err(Error::Sync(header.sync()));
        }
        if header.pid().value() == Self::NULL
            && (header.start() || header.scrambling().value() != 0 || header.control().value() != 1)
        {
            return Err(Error::NullHeader);
        }
        let length = usize::from(bytes[4]);
        let adaptation = match header.control().value() {
            0 => return Err(Error::Control),
            1 => None,
            2 if length != 183 => return Err(Error::AdaptationLength),
            3 if length > 182 => return Err(Error::AdaptationLength),
            _ => Some(Adaptation::read(&bytes[5..5 + length])?),
        };
        if header.control().value() == 2
            && adaptation.is_some_and(|field| field.splice_countdown == Some(0))
        {
            return Err(Error::EmptySplice);
        }
        Ok(Self {
            bytes,
            header,
            adaptation,
        })
    }

    /// Original wire bytes of the complete packet.
    #[must_use]
    pub const fn bytes(&self) -> &'a [u8; Packet::SIZE] {
        self.bytes
    }

    /// The 13-bit packet identifier.
    #[must_use]
    pub const fn pid(&self) -> u16 {
        self.header.pid().value()
    }

    /// The 4-bit continuity counter as received.
    #[must_use]
    pub const fn counter(&self) -> u8 {
        self.header.counter().value()
    }

    /// The upstream transport marked at least one uncorrectable error.
    #[must_use]
    pub const fn damaged(&self) -> bool {
        self.header.error()
    }

    /// A payload unit start. For a section, the first payload byte gives
    /// the number of bytes to skip after it to the new section.
    #[must_use]
    pub const fn starts_unit(&self) -> bool {
        self.header.start()
    }

    /// The transport priority flag.
    #[must_use]
    pub const fn priority(&self) -> bool {
        self.header.priority()
    }

    /// The two stored scrambling control bits. Zero means clear.
    #[must_use]
    pub const fn scrambling(&self) -> u8 {
        self.header.scrambling().value()
    }

    /// The optional field before the payload. It can have length zero.
    #[must_use]
    pub const fn adaptation(&self) -> Option<&Adaptation<'a>> {
        self.adaptation.as_ref()
    }

    /// Offset from the sync byte, equal to [`SIZE`](Self::SIZE) without payload.
    #[must_use]
    pub const fn payload_offset(&self) -> usize {
        if self.adaptation.is_some() {
            5 + self.bytes[4] as usize
        } else {
            4
        }
    }

    /// Original payload, empty for adaptation-only packets.
    #[must_use]
    pub fn payload(&self) -> &'a [u8] {
        &self.bytes[self.payload_offset()..]
    }
}

/// Why a transport packet could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// Number of input bytes, if different from 188.
    Size(usize),

    /// The first byte was not 0x47.
    Sync(u8),

    /// Both payload and adaptation field marked absent.
    Control,

    /// A null packet requires a clear payload with no unit start or adaptation.
    NullHeader,

    /// A flag requires data or another flag which is absent.
    AdaptationFlags,

    /// Reserved bits in an adaptation field were not all ones.
    Reserved,

    /// The piecewise rate for a valid legal time window must be positive.
    ZeroRate,

    /// The packet at a splice point has no payload to finish a frame.
    EmptySplice,

    /// A marker bit in the splice timestamp was clear.
    SpliceMarker,

    /// The declared length does not fit the packet's payload flag.
    AdaptationLength,

    /// An optional field exceeds the adaptation field's own extent.
    ShortAdaptation,

    /// A clock extension outside the range 0 through 299.
    ClockExtension(u16),

    /// An adaptation field stuffing byte was not 0xff.
    Stuffing,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Size(n) => write!(f, "expected 188 transport bytes, got {n}"),
            Self::Sync(byte) => write!(f, "expected sync byte 0x47, got 0x{byte:02x}"),
            Self::Control => f.write_str("reserved adaptation field control"),
            Self::NullHeader => f.write_str("invalid header on a null packet"),
            Self::AdaptationFlags => f.write_str("inconsistent adaptation field flags"),
            Self::Reserved => f.write_str("expected reserved adaptation bits to be set"),
            Self::ZeroRate => f.write_str("zero rate for a valid legal time window"),
            Self::EmptySplice => f.write_str("empty payload at a splice point"),
            Self::SpliceMarker => f.write_str("missing splice timestamp marker bit"),
            Self::AdaptationLength => {
                f.write_str("adaptation length disagrees with the payload flag")
            }
            Self::ShortAdaptation => f.write_str("a field extends past the adaptation field"),
            Self::ClockExtension(ticks) => write!(f, "clock extension {ticks} exceeds 299"),
            Self::Stuffing => f.write_str("expected 0xff adaptation field stuffing"),
        }
    }
}

impl core::error::Error for Error {}
