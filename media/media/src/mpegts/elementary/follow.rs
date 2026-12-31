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

    /// PIDs on which errors could hide a change of assignment.
    map_pids: BTreeSet<u16>,

    /// Programs still carrying the selected stream from the opening directory.
    owners: BTreeSet<u16>,

    /// The selected PID's header and length state.
    pes: Pes,

    /// A PES start has been received, possibly with an incomplete header.
    started: bool,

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
            map_pids: BTreeSet::new(),
            owners: BTreeSet::new(),
            pes,
            started: false,
            stream_id: None,
            totals: Totals::default(),
        })
    }

    pub(super) fn needs(&self, pid: u16) -> bool {
        pid == self.selected.pid || pid == Packet::PAT || self.map_pids.contains(&pid)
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
            if self.owners.is_empty() {
                return Err(Fault::Assignment(pid));
            }
            if !self.started && !packet.starts_unit() {
                return Err(Fault::Pes {
                    pid,
                    reason: PesError::Incomplete,
                });
            }
            self.started = true;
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

    /// A changed version alone is harmless. Only re-evaluate the affected
    /// map, except when a complete PAT replaces the directory.
    fn update(&mut self, packet: &Packet<'_>, sequence: Sequence) -> Result<(), Fault> {
        let pid = self.selected.pid;
        let first = self.programs.associations().is_empty();
        for change in self.programs.push(packet, sequence) {
            match change.map_err(|reason| Fault::Section {
                pid: packet.pid(),
                reason,
            })? {
                Change::Association => {
                    if first {
                        self.reader.start_transport();
                    }
                    let directory = &self.programs.associations()[0];
                    if directory.transport_stream_id() != self.selected.transport {
                        return Err(Fault::Assignment(pid));
                    }
                    self.map_pids = self.programs.entries().map(|entry| entry.pid).collect();
                    if self.map_pids.contains(&pid) {
                        return Err(Fault::Assignment(pid));
                    }
                    self.owners.retain(|&n| self.programs.map(n).is_some());
                }
                Change::Map(entry) => self.check_map(entry.number)?,
                _ => return Err(Fault::Assignment(pid)),
            }
            if self.started && self.owners.is_empty() {
                return Err(Fault::Assignment(pid));
            }
        }
        Ok(())
    }

    fn check_map(&mut self, number: u16) -> Result<(), Fault> {
        let pid = self.selected.pid;
        let map = self.programs.map(number).ok_or(Fault::Assignment(pid))?;
        self.owners.remove(&number);
        for mut stream in map.streams().filter(|stream| stream.pid == pid) {
            if stream.stream_type != self.selected.stream_type {
                return Err(Fault::Conflict(pid));
            }
            if map.descriptors().any(|d| d.tag == 9) || stream.descriptors.any(|d| d.tag == 9) {
                return Err(Fault::ConditionalAccess(pid));
            }
            if self.selected.programs.contains(&number) {
                self.owners.insert(number);
            }
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<Totals, Fault> {
        if let Some((pid, reason)) = self.programs.finish().into_iter().next() {
            return Err(Fault::Section { pid, reason });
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
