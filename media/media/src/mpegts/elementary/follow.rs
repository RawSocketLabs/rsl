//! Follow one assignment through repeated and changing program tables.
//! A transport packet contributes at most one contiguous payload fragment.

use std::collections::BTreeSet;

use media_mpegts::{Change, Packet, Pes, PesEnd, PesError, PesEvent, Programs, Reader, Sequence};

use super::{MpegTsFault as Fault, Selected, Totals};

/// No byte offsets or frame data survive a packet except a split PES header.
pub(super) struct Follow<'a> {
    /// Packets and their continuity, including the boundary of the first transport.
    pub(super) reader: Reader,

    /// Assignment and type at inspection.
    selected: &'a Selected,

    /// Active program tables and incomplete sections.
    programs: Programs,

    /// Program membership of the selected PID across successive tables.
    assignment: Assignment,

    /// The selected PID's header and length state.
    pes: Pes,

    /// First PES stream ID, checked on subsequent packets.
    stream_id: Option<u8>,

    /// Counts of complete headers and elementary bytes.
    totals: Totals,
}

impl<'a> Follow<'a> {
    pub(super) fn new(selected: &'a Selected) -> Result<Self, Fault> {
        let pid = selected.pid;
        let pes = Pes::new(pid).map_err(|reason| Fault::Pes { pid, reason })?;
        Ok(Self {
            reader: Reader::new(selected.len),
            selected,
            programs: Programs::default(),
            assignment: Assignment::default(),
            pes,
            stream_id: None,
            totals: Totals::default(),
        })
    }

    pub(super) fn needs(&self, pid: u16) -> bool {
        pid == self.selected.pid || pid == Packet::PAT || self.assignment.map_pids.contains(&pid)
    }

    /// One payload slice in transport order. The caller may discard it
    /// during validation and write it during replay.
    pub(super) fn push<'p>(
        &mut self,
        packet: &Packet<'p>,
        sequence: Sequence,
    ) -> Result<&'p [u8], Fault> {
        let pid = packet.pid();
        if !self.needs(pid) || sequence == Sequence::Duplicate {
            return Ok(&[]);
        }
        if let Some(fault) = Fault::of_sequence(pid, sequence) {
            return Err(fault);
        }
        if matches!(sequence, Sequence::Discontinuity { counter_jump: true }) {
            return Err(Fault::Interrupted(pid));
        }
        if pid != self.selected.pid {
            self.update(packet, sequence)?;
            return Ok(&[]);
        }
        if !packet.payload().is_empty() {
            if self.assignment.owners.is_empty() {
                return Err(Fault::Assignment(pid));
            }
            if !self.assignment.started && !packet.starts_unit() {
                return Err(Fault::Pes {
                    pid,
                    reason: PesError::Incomplete,
                });
            }
            self.assignment.started = true;
        }
        let mut data: &[u8] = &[];
        for event in self.pes.push(packet, sequence) {
            match event.map_err(|reason| Fault::Pes { pid, reason })? {
                PesEvent::Header(header) => {
                    let id = header.stream_id();
                    if (id >= 0xe0) != self.selected.video
                        || self.stream_id.is_some_and(|prior| prior != id)
                    {
                        return Err(Fault::StreamId { pid, id });
                    }
                    self.stream_id = Some(id);
                    self.totals.packets += 1;
                }
                PesEvent::Data(bytes) => {
                    data = bytes;
                    self.totals.size += bytes.len() as u64;
                }
                PesEvent::End(_) => {}
            }
        }
        Ok(data)
    }

    fn update(&mut self, packet: &Packet<'_>, sequence: Sequence) -> Result<(), Fault> {
        let mut result = Ok(());
        self.reader
            .update_programs(&mut self.programs, packet, sequence, |current, change| {
                if result.is_ok() {
                    result = match change {
                        Ok(change) => self.assignment.observe(self.selected, current, change),
                        Err(reason) => Err(Fault::Section {
                            pid: packet.pid(),
                            reason,
                        }),
                    };
                }
            });
        result
    }

    pub(super) fn finish(mut self) -> Result<Totals, Fault> {
        if let Some((pid, reason)) = self.programs.finish().into_iter().next() {
            return Err(Fault::Section { pid, reason });
        }
        let missing = self
            .programs
            .entries()
            .filter(|p| self.programs.map(p.number).is_none())
            .count();
        if missing != 0 {
            return Err(Fault::MissingMaps(missing));
        }
        let pid = self.selected.pid;
        let end = self
            .pes
            .finish()
            .map_err(|reason| Fault::Pes { pid, reason })?;
        self.totals.at_eof = end == Some(PesEnd::Input);
        Ok(self.totals)
    }
}

/// A shared PID can lose one of several assignments. After extraction begins,
/// at least one original program must carry it continuously to the end.
#[derive(Default)]
struct Assignment {
    /// PIDs on which errors could hide a change of assignment.
    map_pids: BTreeSet<u16>,

    /// Programs still carrying the selected stream from the opening directory.
    owners: BTreeSet<u16>,

    /// The first payload freezes the set of possible owners.
    started: bool,
}

impl Assignment {
    /// Inspect each version immediately. An empty version followed by a
    /// replacement in the same packet can still end an assignment.
    fn observe(
        &mut self,
        selected: &Selected,
        programs: &Programs,
        change: Change,
    ) -> Result<(), Fault> {
        let pid = selected.pid;
        match change {
            Change::Association => {
                let directory = &programs.associations()[0];
                if directory.transport_stream_id() != selected.transport
                    || programs.network_pid() == Some(pid)
                {
                    return Err(Fault::Assignment(pid));
                }
                self.map_pids = programs.entries().map(|entry| entry.pid).collect();
                if self.map_pids.contains(&pid) {
                    return Err(Fault::Assignment(pid));
                }
                self.owners.retain(|&n| programs.map(n).is_some());
            }
            Change::Map(entry) => {
                let number = entry.number;
                let map = programs.map(number).ok_or(Fault::Assignment(pid))?;
                let mut present = false;
                for mut stream in map.streams().filter(|stream| stream.pid == pid) {
                    if stream.stream_type != selected.stream_type {
                        return Err(Fault::Conflict(pid));
                    }
                    if map.descriptors().any(|d| d.tag == 9)
                        || stream.descriptors.any(|d| d.tag == 9)
                    {
                        return Err(Fault::ConditionalAccess(pid));
                    }
                    present = true;
                }
                if !present {
                    self.owners.remove(&number);
                } else if !self.started && selected.programs.contains(&number) {
                    self.owners.insert(number);
                }
            }
            _ => return Err(Fault::Assignment(pid)),
        }
        if self.started && self.owners.is_empty() {
            return Err(Fault::Assignment(pid));
        }
        Ok(())
    }
}
