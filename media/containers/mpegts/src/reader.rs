//! Walk an aligned file with the same packet parser as a live receiver.

use core::fmt;
use core::ops::Range;

use crate::{Change, Continuity, Error, Packet, Programs, SectionError, Sequence};

/// A request for input or the result of reading one transport packet.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Step<'a> {
    /// Supply a window containing this range. It starts at the next
    /// packet and never extends past the declared length of the file.
    Need(Range<u64>),

    /// An aligned, readable packet. Check the sequence before using data.
    Packet {
        /// Offset of its sync byte.
        at: u64,

        /// Borrowed from the input window.
        packet: Packet<'a>,

        /// Result of checking its PID's continuity.
        sequence: Sequence,
    },

    /// One malformed packet was skipped without losing alignment.
    /// Invalidate unfinished data for this PID, or for all PIDs if unknown.
    Skipped {
        /// Offset of the malformed packet.
        at: u64,

        /// PID in its header. Unknown if the sync byte was wrong.
        pid: Option<u16>,

        /// Why the packet could not be read.
        reason: Error,
    },

    /// Reached the declared end. Finish any section or PES readers.
    Done,
}

/// A terminal framing error. Earlier packets are still available to the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadError {
    /// Offset of the failed packet.
    pub at: u64,

    /// Lost synchronization or a short final packet.
    pub reason: Error,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "byte {}: {}", self.at, self.reason)
    }
}

impl core::error::Error for ReadError {}

/// A forward-only walk of an aligned 188-byte transport stream.
/// The caller supplies the bytes and can keep a larger window in memory.
/// A single bad sync byte is recoverable if the declared length includes
/// another full packet and its first byte is a sync byte.
/// The reader never searches payloads for a new packet boundary.
#[derive(Debug)]
pub struct Reader {
    /// Size at open.
    len: u64,

    /// Offset of the next packet to parse.
    next: u64,

    /// Per-PID counters, only for PIDs already seen.
    continuity: Continuity,

    /// Terminal failure, repeated even if the next window is different.
    failed: Option<ReadError>,
}

impl Reader {
    /// Largest input request. A damaged sync byte needs one byte of lookahead.
    pub const MOST: usize = Packet::SIZE + 1;

    /// Start at byte zero of a file of `len` bytes.
    #[must_use]
    pub fn new(len: u64) -> Self {
        Self {
            len,
            next: 0,
            continuity: Continuity::default(),
            failed: None,
        }
    }

    /// Feed the most recent [`Step::Packet`] into the directory before
    /// reading the next packet. The observer sees each change in order and
    /// packet history follows the assignments as in [`Continuity::update_programs`].
    pub fn update_programs(
        &mut self,
        programs: &mut Programs,
        packet: &Packet<'_>,
        sequence: Sequence,
        observe: impl FnMut(&Programs, Result<Change, SectionError>),
    ) {
        self.continuity
            .update_programs(programs, packet, sequence, observe);
    }

    /// Check up to three sync positions in a prefix. A short prefix can
    /// rule out a stream but cannot establish that one exists. Confirm
    /// by reading the program directory.
    #[must_use]
    pub fn may_start_with(start: &[u8]) -> bool {
        start
            .chunks(Packet::SIZE)
            .take(3)
            .all(|chunk| chunk[0] == 0x47)
    }

    /// Read one packet from a window starting at file offset `at`.
    /// On [`Step::Need`], call again with a window containing the requested
    /// range. Insufficient windows yield another request without advancing.
    ///
    /// # Errors
    /// The file ends inside a packet or the reader loses synchronization.
    /// The same error is returned on all subsequent calls.
    pub fn read<'a>(&mut self, at: u64, bytes: &'a [u8]) -> Result<Step<'a>, ReadError> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        let start = self.next;
        let remaining = usize::try_from(self.len - start).unwrap_or(usize::MAX);
        if remaining == 0 {
            return Ok(Step::Done);
        }
        if remaining < Packet::SIZE {
            return Err(self.stop(Error::Size(remaining)));
        }
        let end = start + Packet::SIZE as u64;
        let window = start
            .checked_sub(at)
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|index| bytes.get(index..))
            .unwrap_or_default();
        let Some(packet_bytes) = window.first_chunk::<{ Packet::SIZE }>() else {
            return Ok(Step::Need(start..end));
        };
        let step = match Packet::read(packet_bytes) {
            Ok(packet) => Step::Packet {
                at: start,
                sequence: self.continuity.check(&packet),
                packet,
            },
            Err(reason @ Error::Sync(_)) => {
                if remaining < 2 * Packet::SIZE {
                    return Err(self.stop(reason));
                }
                match window.get(Packet::SIZE) {
                    None => return Ok(Step::Need(start..end + 1)),
                    Some(0x47) => self.continuity.reset(),
                    _ => return Err(self.stop(reason)),
                }
                Step::Skipped {
                    at: start,
                    pid: None,
                    reason,
                }
            }
            Err(reason) => {
                let pid = u16::from_be_bytes([packet_bytes[1], packet_bytes[2]]) & 0x1fff;
                self.continuity.forget(pid);
                Step::Skipped {
                    at: start,
                    pid: Some(pid),
                    reason,
                }
            }
        };
        self.next = end;
        Ok(step)
    }

    fn stop(&mut self, reason: Error) -> ReadError {
        let failure = ReadError {
            at: self.next,
            reason,
        };
        self.failed = Some(failure);
        failure
    }
}
