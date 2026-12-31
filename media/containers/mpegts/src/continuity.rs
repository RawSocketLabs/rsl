//! Continuity is local to a PID. A clock-only packet leaves the counter
//! alone, and a single retransmission can have a new PCR.

use alloc::collections::BTreeMap;
use alloc::collections::btree_map::Entry;

use crate::{Change, Packet, Programs, SectionError};

/// The relation to the preceding packet on the same PID.
//~ models itu-t-h222-0#2.4.3.3
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sequence {
    /// No earlier packet, or the packet following a transport error.
    First,

    /// The expected counter, including a wrap from fifteen to zero.
    Next,

    /// A permitted repeat. Do not consume its payload twice.
    Duplicate,

    /// The discontinuity indicator is set. The counter may jump.
    Discontinuity {
        /// A counter jump was observed here. A time-base change alone
        /// can set the flag without interrupting the payload sequence.
        counter_jump: bool,
    },

    /// A counter mismatch, changed retransmission, or a third copy.
    Gap {
        /// Counter expected if there was no duplicate.
        expected: u8,

        /// Counter received.
        found: u8,
    },

    /// A transport error. This PID's history was discarded.
    Damaged,

    /// Null packets have no counter sequence.
    Null,
}

/// The last packet received on one PID.
#[derive(Debug)]
struct Previous {
    /// The bytes to compare, including header and stuffing.
    bytes: [u8; Packet::SIZE],

    /// A second copy of this payload has already been received.
    repeated: bool,

    /// A counter jump has already occurred in this run of set discontinuity flags.
    jumped: bool,
}

impl Previous {
    /// The PCR occupies six bytes immediately after the flags, if set.
    /// All other bytes must agree, including any original clock reference.
    fn matches(&self, packet: &Packet<'_>) -> bool {
        let now = packet.bytes();
        if packet.adaptation().is_some_and(|a| a.pcr.is_some()) {
            self.bytes[..6] == now[..6] && self.bytes[12..] == now[12..]
        } else {
            self.bytes == *now
        }
    }

    fn check(&mut self, packet: &Packet<'_>) -> Sequence {
        let prior = self.bytes[3] & 15;
        let payload = !packet.payload().is_empty();
        let found = packet.counter();
        let same = payload && found == prior && self.matches(packet);
        let signalled = packet
            .adaptation()
            .is_some_and(super::Adaptation::discontinuity);
        let expected = (prior + u8::from(payload)) & 15;
        let result = if same && !self.repeated {
            Sequence::Duplicate
        } else if !same && signalled && (found == expected || !self.jumped) {
            Sequence::Discontinuity {
                counter_jump: found != expected,
            }
        } else if found == expected {
            Sequence::Next
        } else {
            Sequence::Gap { expected, found }
        };

        // H.222.0 2.4.3.5 permits one counter jump over the entire
        // discontinuity state. A repeat does not consume that allowance.
        self.jumped = signalled && (self.jumped || (!same && found != expected));
        self.bytes = *packet.bytes();
        self.repeated = same;
        result
    }
}

/// One remembered packet per active PID, bounded by the 13-bit PID
/// space. Reset at a new transport stream, not at an ordinary HLS segment
/// boundary. This checks packet sequence. Additional constraints on
/// where the jump and flags can occur depend on the program's PCR PID
/// and the system time base, which are outside this check.
#[derive(Debug, Default)]
pub struct Continuity {
    /// Entries for non-null PIDs without a pending transport error.
    previous: BTreeMap<u16, Previous>,
}

impl Continuity {
    /// Compare and remember a packet. The packet after a gap is checked
    /// against the received counter, so a single loss yields one gap.
    /// A retransmission takes precedence over a repeated discontinuity flag.
    /// Without prior state, the first undamaged packet returns [`Sequence::First`]
    /// even when it signals a discontinuity. Its flags remain on the packet.
    #[must_use]
    pub fn check(&mut self, packet: &Packet<'_>) -> Sequence {
        let pid = packet.pid();
        if pid == Packet::NULL {
            return Sequence::Null;
        }
        if packet.damaged() {
            self.previous.remove(&pid);
            return Sequence::Damaged;
        }
        match self.previous.entry(pid) {
            Entry::Occupied(mut entry) => entry.get_mut().check(packet),
            Entry::Vacant(entry) => {
                entry.insert(Previous {
                    bytes: *packet.bytes(),
                    repeated: false,
                    jumped: false,
                });
                Sequence::First
            }
        }
    }

    /// Feed a packet and the result of [`Self::check`] into a program directory.
    /// The observer sees each change or error in order, before the next section
    /// can replace a map. Use one directory with this history.
    ///
    /// A complete PAT forgets counters only for newly assigned map PIDs. A
    /// transport ID change forgets all PIDs except the PAT itself. Unchanged
    /// assignments retain their counters and partial sections.
    pub fn update_programs(
        &mut self,
        programs: &mut Programs,
        packet: &Packet<'_>,
        sequence: Sequence,
        observe: impl FnMut(&Programs, Result<Change, SectionError>),
    ) {
        programs.apply(packet, sequence, Some(self), observe);
    }

    /// Forget the packet on a PID that could not be parsed.
    pub(crate) fn forget(&mut self, pid: u16) {
        self.previous.remove(&pid);
    }

    /// Keep the directory packet that established the new transport.
    pub(crate) fn start_transport(&mut self) {
        self.previous.retain(|&pid, _| pid == Packet::PAT);
    }

    /// Forget the counters and duplicate history of all PIDs.
    pub fn reset(&mut self) {
        self.previous.clear();
    }
}
