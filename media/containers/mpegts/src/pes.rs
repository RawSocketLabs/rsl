//! Packetized elementary stream (PES) reassembly without buffering frames.

mod header;

use alloc::vec::Vec;
use core::fmt;

pub use header::PesHeader;

use crate::{Packet, Sequence};

/// Why packet data ended. A boundary alone says nothing about whether a
/// coded picture or audio frame is complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PesEnd {
    /// The exact number of bytes declared in the header arrived.
    Length,

    /// A new unit started after a video packet of unspecified length.
    Next,

    /// The caller ended the input during video of unspecified length.
    Input,
}

/// An event for one audio or video PES packet. A header can be followed
/// by zero or more borrowed fragments. Keep any assembled data provisional
/// until the end, since an interruption can invalidate it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PesEvent<'a> {
    /// A complete clear header, possibly assembled over several packets.
    Header(PesHeader),

    /// A nonempty suffix of this transport packet, starting at offset
    /// [`Packet::SIZE`] minus the fragment length. No PES header bytes.
    Data(&'a [u8]),

    /// A complete declared length or the next unit boundary.
    End(PesEnd),
}

/// Position on a single PID. A partial header is held separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// No start yet, or waiting to recover from damage.
    Waiting,

    /// Need more header bytes.
    Header,

    /// Remaining byte count, absent for unbounded video.
    Data(Option<usize>),

    /// A finite PES ended. Another payload requires a new start.
    Complete,
}

/// A single TS packet can end an old PES and carry an entire new one.
type Events<'a> = [Option<Result<PesEvent<'a>, PesError>>; 4];

/// Follow audio and video PES packets on one PID. The only buffered
/// bytes are those of a split header, at most [`PesHeader::MAX_SIZE`].
/// The caller owns the payload and chooses how much to retain. Start
/// anywhere and keep the same reader across ordinary segment boundaries.
//~ models itu-t-h222-0#2.4.1
#[derive(Debug)]
pub struct Pes {
    /// PID selected by the caller, typically from the program map.
    pid: u16,

    /// What the next payload can contain.
    state: State,

    /// Bytes from a header split over multiple transport packets.
    partial: Vec<u8>,
}

impl Pes {
    /// Select a program element PID. Use a new reader when a program map
    /// assigns the PID to a different stream.
    ///
    /// # Errors
    /// The PID is reserved or outside the transport PID range.
    pub const fn new(pid: u16) -> Result<Self, PesError> {
        if pid < 16 || pid >= Packet::NULL {
            return Err(PesError::Pid(pid));
        }
        Ok(Self {
            pid,
            state: State::Waiting,
            partial: Vec::new(),
        })
    }

    /// Feed a packet and its result from [`crate::Continuity::check`].
    /// An error ends the affected PES. Keep iterating because a new one
    /// may start in that very packet. The reader ignores duplicates and
    /// unrelated PIDs. A gap also invalidates video of unspecified length.
    /// Report transport errors independently using [`Sequence`].
    pub fn push<'a>(
        &mut self,
        packet: &Packet<'a>,
        sequence: Sequence,
    ) -> impl Iterator<Item = Result<PesEvent<'a>, PesError>> + use<'a> {
        let mut events: Events<'a> = [None, None, None, None];
        if self.pid == packet.pid()
            && sequence != Sequence::Duplicate
            && let Err(error) = self.accept(packet, sequence, &mut events)
        {
            self.reset();
            events[1] = Some(Err(error));
        }
        events.into_iter().flatten()
    }

    /// Close video of unspecified length at EOF. Returns `None` if there
    /// is no open PES, including a finite packet that already ended.
    /// Always forgets the current position.
    ///
    /// # Errors
    /// The input ended during a header or before a declared length.
    pub fn finish(&mut self) -> Result<Option<PesEnd>, PesError> {
        let state = self.state;
        self.reset();
        match state {
            State::Waiting | State::Complete => Ok(None),
            State::Data(None) => Ok(Some(PesEnd::Input)),
            State::Header | State::Data(Some(_)) => Err(PesError::Incomplete),
        }
    }

    /// Discard any open PES and wait for a fresh start.
    pub fn reset(&mut self) {
        self.state = State::Waiting;
        self.partial.clear();
    }

    fn accept<'a>(
        &mut self,
        packet: &Packet<'a>,
        sequence: Sequence,
        events: &mut Events<'a>,
    ) -> Result<(), PesError> {
        let damaged = packet.damaged() || sequence == Sequence::Damaged;
        let lost = damaged
            || matches!(
                sequence,
                Sequence::First
                    | Sequence::Gap { .. }
                    | Sequence::Discontinuity { counter_jump: true }
            );
        let mut bytes = packet.payload();
        if lost || packet.starts_unit() {
            events[0] = match self.state {
                State::Data(None) if !lost && !bytes.is_empty() => {
                    Some(Ok(PesEvent::End(PesEnd::Next)))
                }
                State::Header | State::Data(_) => Some(Err(PesError::Incomplete)),
                State::Waiting | State::Complete => None,
            };
            self.reset();
        }
        if damaged {
            return Ok(());
        }
        if packet.scrambling() != 0 {
            return Err(PesError::TransportScrambling);
        }
        if packet.starts_unit() {
            if bytes.is_empty() {
                return Err(PesError::EmptyStart);
            }
            self.state = State::Header;
        } else if bytes.is_empty() || self.state == State::Waiting {
            return Ok(());
        } else if self.state == State::Complete {
            return Err(PesError::Excess);
        }

        if self.state == State::Header {
            let Some(header) = self.header(&mut bytes)? else {
                return Ok(());
            };
            if header.scrambling() != 0 {
                return Err(PesError::Scrambling);
            }
            self.state = State::Data(header.payload_len().map(usize::from));
            events[1] = Some(Ok(PesEvent::Header(header)));
        }
        if let State::Data(Some(remaining)) = self.state {
            let after = remaining.checked_sub(bytes.len()).ok_or(PesError::Excess)?;
            if after == 0 {
                self.state = State::Complete;
                events[3] = Some(Ok(PesEvent::End(PesEnd::Length)));
            } else {
                self.state = State::Data(Some(after));
            }
        }
        if !bytes.is_empty() {
            events[2] = Some(Ok(PesEvent::Data(bytes)));
        }
        Ok(())
    }

    /// Parse the usual contiguous header directly. A split header asks for
    /// its six-byte prefix, the next three bytes and finally any options.
    fn header(&mut self, bytes: &mut &[u8]) -> Result<Option<PesHeader>, PesError> {
        if self.partial.is_empty() {
            match PesHeader::read(bytes) {
                Ok(header) => {
                    *bytes = &bytes[header.bytes().len()..];
                    return Ok(Some(header));
                }
                Err(PesError::Need(_)) => {
                    self.partial.extend_from_slice(bytes);
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        }
        loop {
            match PesHeader::read(&self.partial) {
                Ok(header) => {
                    self.partial.clear();
                    return Ok(Some(header));
                }
                Err(PesError::Need(size)) => {
                    let count = (size - self.partial.len()).min(bytes.len());
                    if count == 0 {
                        return Ok(None);
                    }
                    let (part, rest) = bytes.split_at(count);
                    self.partial.extend_from_slice(part);
                    *bytes = rest;
                }
                Err(error) => return Err(error),
            }
        }
    }
}

/// A PES framing or transport error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PesError {
    /// Invalid program element PID.
    Pid(u16),

    /// The next total byte count needed to parse the header.
    Need(usize),

    /// Expected the three-byte start code prefix.
    Prefix,

    /// Only audio and video stream IDs are supported.
    StreamId(u8),

    /// Declared lengths or optional field sizes disagree.
    Length,

    /// Invalid fixed bits, markers or combination of flags.
    Flags,

    /// Invalid timestamp marker or prefix.
    Timestamp,

    /// Invalid elementary stream clock.
    Clock,

    /// Invalid elementary stream rate.
    Rate,

    /// Invalid bytes or more than 32 bytes of header stuffing.
    Stuffing,

    /// Scrambled transport payload.
    TransportScrambling,

    /// Scrambled PES payload.
    Scrambling,

    /// A unit start without a payload byte.
    EmptyStart,

    /// Interrupted PES header or payload.
    Incomplete,

    /// More payload than the declared PES length permits.
    Excess,
}

impl fmt::Display for PesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Pid(pid) => write!(f, "invalid elementary stream PID {pid:#06x}"),
            Self::Need(size) => write!(f, "need {size} bytes from the start of the PES header"),
            Self::Prefix => f.write_str("missing PES start code prefix"),
            Self::StreamId(id) => write!(f, "unsupported PES stream ID {id:#04x}"),
            Self::Length => f.write_str("invalid PES length"),
            Self::Flags => f.write_str("invalid PES flags or marker bits"),
            Self::Timestamp => f.write_str("invalid PES timestamp"),
            Self::Clock => f.write_str("invalid elementary stream clock"),
            Self::Rate => f.write_str("invalid elementary stream rate"),
            Self::Stuffing => f.write_str("invalid PES header stuffing"),
            Self::TransportScrambling => f.write_str("scrambled transport payload"),
            Self::Scrambling => f.write_str("scrambled PES payload"),
            Self::EmptyStart => f.write_str("PES start without a payload"),
            Self::Incomplete => f.write_str("incomplete PES packet"),
            Self::Excess => f.write_str("payload exceeds declared PES length"),
        }
    }
}

impl core::error::Error for PesError {}
