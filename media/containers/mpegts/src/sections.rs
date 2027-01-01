//! Reassemble just the PID selected by the caller. At most one section
//! per PID can be incomplete. A pointer may finish it and begin another.

use alloc::vec::Vec;

use crate::{Packet, Section, SectionError, Sequence};

/// Split one PID into PAT sections, or into PMT and private sections.
/// The default selects PID zero. Start anywhere
/// in the stream. After a loss or an invalid length, wait for a pointer.
/// Incomplete data takes at most [`Section::MAX_SIZE`] bytes.
//~ models itu-t-h222-0#2.4.4.3
#[derive(Debug, Default)]
pub struct Sections {
    /// Zero for the PAT or a PID assigned to program maps.
    pid: u16,

    /// Only a section that spans a packet boundary needs to be saved.
    partial: Vec<u8>,

    /// After reaching the end of a section, the next payload needs a
    /// pointer of zero. At startup there may be a previous section to skip.
    at_boundary: bool,
}

impl Sections {
    /// Choose PID zero for the PAT or a program map PID from the PAT.
    ///
    /// # Errors
    /// Reserved or out-of-range PID.
    pub const fn new(pid: u16) -> Result<Self, SectionError> {
        if pid != Packet::PAT && (pid < 16 || pid >= Packet::NULL) {
            return Err(SectionError::Pid(pid));
        }
        Ok(Self {
            pid,
            partial: Vec::new(),
            at_boundary: false,
        })
    }

    /// Feed one packet with the result of [`crate::Continuity::check`].
    /// Packets on other PIDs and duplicates have no effect. Read results
    /// in order. One bad section can be followed by a good one even in
    /// the same packet. Keep reporting sequence gaps separately.
    #[must_use]
    pub fn push(
        &mut self,
        packet: &Packet<'_>,
        sequence: Sequence,
    ) -> Vec<Result<Section, SectionError>> {
        let mut output = Vec::new();
        if packet.pid() != self.pid || sequence == Sequence::Duplicate {
            return output;
        }
        if packet.damaged()
            || matches!(
                sequence,
                Sequence::First
                    | Sequence::Gap { .. }
                    | Sequence::Damaged
                    | Sequence::Discontinuity { counter_jump: true }
            )
        {
            output.extend(self.finish().err().map(Err));
        }
        if packet.damaged() || sequence == Sequence::Damaged {
            return output;
        }
        if packet.scrambling() != 0 {
            self.reset();
            output.push(Err(SectionError::Scrambled));
            return output;
        }
        let payload = packet.payload();
        if packet.starts_unit() {
            self.starts(payload, &mut output);
        } else if !self.partial.is_empty() {
            self.continue_section(payload, false, &mut output);
        } else if self.at_boundary && !payload.is_empty() {
            self.reset();
            output.push(Err(SectionError::Pointer));
        }
        output
    }

    /// Finish a stream and forget synchronization.
    ///
    /// # Errors
    /// A section was still in progress.
    pub fn finish(&mut self) -> Result<(), SectionError> {
        let incomplete = !self.partial.is_empty();
        self.reset();
        if incomplete {
            Err(SectionError::Incomplete)
        } else {
            Ok(())
        }
    }

    /// Whether the next payload can finish a section already in progress.
    pub(crate) fn in_progress(&self) -> bool {
        !self.partial.is_empty()
    }

    fn reset(&mut self) {
        self.partial.clear();
        self.at_boundary = false;
    }

    /// The prefix may end a pending section. The suffix must contain at
    /// least the first byte of a new one. A known pointer remains useful
    /// even if the previous section was corrupt.
    fn starts(&mut self, payload: &[u8], output: &mut Vec<Result<Section, SectionError>>) {
        let Some((prefix, mut bytes)) = payload
            .split_first()
            .and_then(|(&pointer, body)| body.split_at_checked(usize::from(pointer)))
            .filter(|(_, suffix)| !suffix.is_empty() && suffix[0] != 0xff)
        else {
            self.reset();
            output.push(Err(SectionError::Pointer));
            return;
        };
        if !self.partial.is_empty() {
            self.continue_section(prefix, true, output);
        } else if self.at_boundary && !prefix.is_empty() {
            output.push(Err(SectionError::Pointer));
        }
        self.at_boundary = false;
        while !bytes.is_empty() && bytes[0] != 0xff {
            if bytes.len() < 3 {
                self.partial.extend_from_slice(bytes);
                return;
            }
            let size = match Section::size(bytes) {
                Ok(size) => size,
                Err(error) => {
                    output.push(Err(error));
                    return;
                }
            };
            let Some((whole, rest)) = bytes.split_at_checked(size) else {
                self.partial.extend_from_slice(bytes);
                return;
            };
            output.push(Self::read(self.pid, whole));
            bytes = rest;
        }
        self.boundary(bytes, output);
    }

    /// Append only the bytes belonging to the section. A transport header
    /// may even split the three-byte section prefix.
    fn continue_section(
        &mut self,
        mut bytes: &[u8],
        pointer: bool,
        output: &mut Vec<Result<Section, SectionError>>,
    ) {
        self.extend(&mut bytes, 3);
        if self.partial.len() >= 3 {
            let size = match Section::size(&self.partial) {
                Ok(size) => size,
                Err(error) => {
                    self.reset();
                    output.push(Err(error));
                    return;
                }
            };
            self.extend(&mut bytes, size);
            if self.partial.len() == size {
                output.push(Self::read(self.pid, &self.partial));
                self.partial.clear();
                if !pointer {
                    self.boundary(bytes, output);
                } else if !bytes.is_empty() {
                    output.push(Err(SectionError::Pointer));
                }
                return;
            }
        }
        if pointer {
            self.reset();
            output.push(Err(SectionError::Incomplete));
        }
    }

    fn extend(&mut self, bytes: &mut &[u8], target: usize) {
        let count = target.saturating_sub(self.partial.len()).min(bytes.len());
        let (part, rest) = bytes.split_at(count);
        self.partial.extend_from_slice(part);
        *bytes = rest;
    }

    fn boundary(&mut self, rest: &[u8], output: &mut Vec<Result<Section, SectionError>>) {
        self.at_boundary = true;
        if rest.iter().any(|&byte| byte != 0xff) {
            output.push(Err(SectionError::Stuffing));
        }
    }

    fn read(pid: u16, bytes: &[u8]) -> Result<Section, SectionError> {
        if (pid == Packet::PAT) != (bytes[0] == 0) {
            return Err(SectionError::Table(bytes[0]));
        }
        Section::read(bytes)
    }
}
