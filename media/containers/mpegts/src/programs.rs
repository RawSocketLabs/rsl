//! A directory becomes current as a whole. A program map is complete in
//! one section and changes independently of the directory.

use alloc::collections::BTreeMap;
use alloc::collections::btree_map::Entry;
use alloc::vec::Vec;

use crate::{
    Association, Continuity, Packet, Program, ProgramMap, Section, SectionError, Sections, Sequence,
};

/// Which part of [`Programs`] to read again after a packet.
/// With [`Programs::push`], only the final state after that packet is available.
/// [`Continuity::update_programs`] reports each state as it takes effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Change {
    /// A complete PAT took effect. Previously selected programs may be gone.
    Association,

    /// The map for this program changed, possibly to an empty definition.
    Map(Program),
}

/// Current program assignments and the maps received for them.
///
/// Pass packets in transmission order. The current PAT stays in effect until
/// a complete current replacement arrives. A PMT only applies on the PID
/// assigned to that program. Announcements of future versions are ignored.
/// A version can wrap or be skipped during packet loss.
///
/// Keeps at most two sets of 256 PAT sections, one map per listed program
/// and one incomplete section per map PID. Use [`Sections`] directly to
/// watch just a subset of PIDs or to get private data and future versions.
//~ models itu-t-h222-0#2.4.4.1
#[derive(Debug, Default)]
pub struct Programs {
    /// PID zero.
    pat: Sections,

    /// Sections of the current version, in section number order.
    active: Vec<Association>,

    /// A replacement still missing at least one section.
    pending: Option<Candidate>,

    /// Assignment by program number, including an optional zero entry.
    assignments: BTreeMap<u16, u16>,

    /// One receiver for each distinct assigned PID.
    receivers: BTreeMap<u16, Receiver>,

    /// Only programs with a current map, keyed by program number.
    maps: BTreeMap<u16, ProgramMap>,
}

/// One version in progress. Repeated sections only touch their own slot.
#[derive(Debug)]
struct Candidate {
    /// ID of the transport carrying this version.
    transport: u16,

    /// Five-bit version number.
    version: u8,

    /// Last section number, inclusive.
    last: u8,

    /// Unique current sections by number.
    sections: BTreeMap<u8, Association>,
}

/// Several programs can share a PMT PID.
#[derive(Debug)]
struct Receiver {
    /// Program numbers in ascending order.
    members: Vec<u16>,

    /// Storage for partial payloads is allocated only on first use.
    sections: Sections,

    /// Only needed for a partial section spanning a PAT change. The split
    /// can even precede both bytes of the program number.
    continuous: Option<alloc::boxed::Box<[u16]>>,
}

impl Receiver {
    /// Carry the unfinished section while restricting it to programs
    /// continuously assigned to this PID. Later sections have no restriction.
    fn resume(&mut self, previous: Self) {
        if previous.sections.in_progress() {
            let old = previous.continuous.as_deref().unwrap_or(&previous.members);
            let retained: Vec<_> = self
                .members
                .iter()
                .copied()
                .filter(|number| old.binary_search(number).is_ok())
                .collect();
            if retained.is_empty() {
                return;
            }
            if retained.len() != self.members.len() {
                self.continuous = Some(retained.into_boxed_slice());
            }
        }
        self.sections = previous.sections;
    }

    fn push(
        &mut self,
        packet: &Packet<'_>,
        sequence: Sequence,
    ) -> Vec<Result<Section, SectionError>> {
        let mut results = self.sections.push(packet, sequence);
        if let Some(first) = results.first_mut()
            && let Some(numbers) = self.continuous.take()
            && let Ok(Section::Map(map)) = first
            && map.current()
            && numbers.binary_search(&map.program_number()).is_err()
        {
            *first = Err(SectionError::Unannounced(map.program_number()));
        }
        results
    }
}

impl Programs {
    /// Feed a packet together with the result of [`crate::Continuity::check`].
    /// Reports table changes and errors in order. Check the sequence itself
    /// for gaps. A private section or a packet outside the current directory
    /// produces no change. The incoming PAT and current maps remain available
    /// via [`Self::associations`] and [`Self::map`]. To see each intermediate
    /// state and manage counters for reassigned PIDs, use
    /// [`Continuity::update_programs`] or [`crate::Reader::update_programs`].
    #[must_use]
    pub fn push(
        &mut self,
        packet: &Packet<'_>,
        sequence: Sequence,
    ) -> Vec<Result<Change, SectionError>> {
        let mut changes = Vec::new();
        self.apply(packet, sequence, None, |_, change| changes.push(change));
        changes
    }

    /// Invoke the observer between sections, including replacements in one packet.
    pub(crate) fn apply(
        &mut self,
        packet: &Packet<'_>,
        sequence: Sequence,
        mut history: Option<&mut Continuity>,
        mut observe: impl FnMut(&Self, Result<Change, SectionError>),
    ) {
        let pid = packet.pid();
        let repeat = sequence == Sequence::Duplicate && packet.starts_unit() && !self.all_mapped();
        let input = if pid == Packet::PAT {
            // A jump can interrupt partial bytes, but complete CRC-checked
            // sections already received for this version remain usable.
            self.pat.push(packet, sequence)
        } else if let Some(receiver) = self.receivers.get_mut(&pid) {
            if repeat {
                // A shared PID keeps its counter while one program leaves and
                // returns. For the returning program a repeated start is new.
                // Skip the pointer prefix and restart any trailing section
                // using only bytes transmitted under the current assignments.
                receiver.continuous = None;
                let mut sections = receiver.push(packet, Sequence::First);

                // Decide for the whole packet before installing any version.
                // Never replay changes or errors for continuing assignments.
                sections.retain(|result| {
                    matches!(result, Ok(Section::Map(map))
                        if self.map_pid(map.program_number()) == Some(pid)
                            && self.map(map.program_number()).is_none())
                });
                sections
            } else {
                receiver.push(packet, sequence)
            }
        } else {
            return;
        };
        for result in input {
            let update = match result {
                Ok(Section::Association(section)) if section.current() => {
                    self.associate(section, history.as_deref_mut())
                }
                Ok(Section::Map(map)) if map.current() => self.install(pid, map),
                Ok(_) => continue,
                Err(error) => Err(error),
            };
            if let Some(change) = update.transpose() {
                observe(self, change);
            }
        }
    }

    /// Sections of the last complete current PAT, ordered by section number.
    /// Empty until a complete version has been received.
    #[must_use]
    pub fn associations(&self) -> &[Association] {
        &self.active
    }

    /// Program entries in PAT order, excluding network information.
    pub fn entries(&self) -> impl Iterator<Item = Program> + '_ {
        self.active
            .iter()
            .flat_map(Association::entries)
            .filter(|p| !p.is_network())
    }

    /// Whether every listed program has a current map. A network entry
    /// does not need a map. False for a directory with no programs.
    #[must_use]
    pub fn all_mapped(&self) -> bool {
        !self.maps.is_empty()
            && self.maps.len() + usize::from(self.network_pid().is_some()) == self.assignments.len()
    }

    /// Network information PID, if one was assigned.
    #[must_use]
    pub fn network_pid(&self) -> Option<u16> {
        self.assignments.get(&0).copied()
    }

    /// Map PID assigned to a nonzero program number, even if the map itself
    /// has not been received.
    #[must_use]
    pub fn map_pid(&self, number: u16) -> Option<u16> {
        self.assignments
            .get(&number)
            .filter(|_| number != 0)
            .copied()
    }

    /// Latest current definition of a listed program. A valid definition
    /// can contain no streams during a discontinuity.
    #[must_use]
    pub fn map(&self, number: u16) -> Option<&ProgramMap> {
        self.maps.get(&number)
    }

    /// Finish the input and list PIDs with incomplete sections or a pending
    /// PAT. Leaves the last complete directory and maps available for
    /// inspection. Start a different input with a fresh [`Programs`].
    #[must_use]
    pub fn finish(&mut self) -> Vec<(u16, SectionError)> {
        let mut errors = Vec::new();
        let pending = self.pending.take().is_some();
        if self.pat.finish().is_err() || pending {
            errors.push((Packet::PAT, SectionError::Incomplete));
        }
        for (&pid, receiver) in &mut self.receivers {
            receiver.continuous = None;
            if let Err(error) = receiver.sections.finish() {
                errors.push((pid, error));
            }
        }
        errors
    }

    /// Conflicting sections cannot form a new version. Keep the active
    /// table unchanged and discard a candidate that disagrees with itself.
    fn associate(
        &mut self,
        section: Association,
        history: Option<&mut Continuity>,
    ) -> Result<Option<Change>, SectionError> {
        let transport = section.transport_stream_id();
        let version = section.version();
        if self.active.first().is_some_and(|active| {
            active.transport_stream_id() == transport && active.version() == version
        }) {
            return if self.active.get(usize::from(section.number())) == Some(&section) {
                Ok(None)
            } else {
                Err(SectionError::Conflict)
            };
        }

        let mut candidate = self
            .pending
            .take()
            .filter(|c| c.transport == transport && c.version == version)
            .unwrap_or_else(|| Candidate {
                transport,
                version,
                last: section.last(),
                sections: BTreeMap::new(),
            });
        if candidate.last != section.last() {
            return Err(SectionError::Conflict);
        }
        match candidate.sections.entry(section.number()) {
            Entry::Vacant(slot) => {
                slot.insert(section);
            }
            Entry::Occupied(slot) if slot.get() != &section => return Err(SectionError::Conflict),
            Entry::Occupied(_) => {}
        }
        if candidate.sections.len() <= usize::from(candidate.last) {
            self.pending = Some(candidate);
            return Ok(None);
        }
        self.activate(candidate, history)?;
        Ok(Some(Change::Association))
    }

    /// Build indexes only once the last missing section arrives. Check all
    /// assignments before moving any old maps or partially received sections.
    fn activate(
        &mut self,
        candidate: Candidate,
        history: Option<&mut Continuity>,
    ) -> Result<(), SectionError> {
        let mut assignments = BTreeMap::new();
        for entry in candidate.sections.values().flat_map(Association::entries) {
            if assignments.insert(entry.number, entry.pid).is_some() {
                return Err(SectionError::RepeatedProgram(entry.number));
            }
        }
        let mut receivers = BTreeMap::<u16, Receiver>::new();
        for (&number, &pid) in assignments.range(1..) {
            let receiver = match receivers.entry(pid) {
                Entry::Vacant(slot) => slot.insert(Receiver {
                    members: Vec::new(),
                    sections: Sections::new(pid)?,
                    continuous: None,
                }),
                Entry::Occupied(slot) => slot.into_mut(),
            };
            receiver.members.push(number);
        }

        let same_transport = self
            .active
            .first()
            .is_some_and(|active| active.transport_stream_id() == candidate.transport);
        if let Some(history) = history {
            if !same_transport && !self.active.is_empty() {
                history.start_transport();
            } else {
                // A packet seen before its map PID was assigned cannot be a
                // retransmission of a packet in the new assignment.
                for (&pid, next) in &receivers {
                    let continuous = self.receivers.get(&pid).is_some_and(|old| {
                        next.members
                            .iter()
                            .any(|n| old.members.binary_search(n).is_ok())
                    });
                    if !continuous {
                        history.forget(pid);
                    }
                }
            }
        }
        if same_transport {
            self.maps
                .retain(|number, _| assignments.get(number) == self.assignments.get(number));
            for (pid, receiver) in &mut receivers {
                if let Some(previous) = self.receivers.remove(pid) {
                    receiver.resume(previous);
                }
            }
        } else {
            self.maps.clear();
        }
        self.active = candidate.sections.into_values().collect();
        self.assignments = assignments;
        self.receivers = receivers;
        Ok(())
    }

    fn install(&mut self, pid: u16, map: ProgramMap) -> Result<Option<Change>, SectionError> {
        let number = map.program_number();
        if self.map_pid(number) != Some(pid) {
            return Err(SectionError::Unannounced(number));
        }
        if let Some(previous) = self.maps.get(&number)
            && previous.version() == map.version()
        {
            return if previous == &map {
                Ok(None)
            } else {
                Err(SectionError::Conflict)
            };
        }
        self.maps.insert(number, map);
        Ok(Some(Change::Map(Program { number, pid })))
    }
}
