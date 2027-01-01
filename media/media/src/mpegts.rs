//! Stop at the first complete set of current maps listing at least one stream.
//! A map gives no duration or frame rate. Several programs can share a PID.

mod elementary;

pub use elementary::ElementaryPlan;

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use media_mpegts::{
    Association, Change, Descriptors, Packet, Program, ProgramMap, Programs, Reader, SectionError,
    Sequence, Step, Stream,
};
use media_types::Packing;

use crate::input::Input;
use crate::note::Notes;
use crate::{Codec, Coverage, ErrorKind, Fault, Kind, Note, Setup, Track};

/// An MPEG transport stream at the point where its programs became known.
///
/// Each elementary PID gets one track index, in order of first appearance in
/// the [directory](Self::entries) and then in its maps. A PID can belong to
/// several programs. Later changes to a broadcast are outside this snapshot.
/// The original sections, including private descriptors, are available through
/// [`Self::associations`] and [`Self::map`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MpegTs {
    /// Sections of the last complete program association table (PAT).
    associations: Vec<Association>,

    /// Current program map tables (PMTs), keyed by program number.
    maps: BTreeMap<u16, ProgramMap>,

    /// First appearance of each elementary PID, in track order.
    streams: Vec<Elementary>,

    /// Reverse lookup for a stream in a program map.
    indices: BTreeMap<u16, u32>,
}

/// Why a transport packet could not be inspected or copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MpegTsFault {
    /// A packet could not be parsed.
    #[error(transparent)]
    Packet(media_mpegts::Error),

    /// The transport error indicator is set.
    #[error("transport error on PID {0}")]
    Damaged(u16),

    /// A discontinuity without a discontinuity indicator.
    #[error("expected counter {expected} on PID {pid}, found {found}")]
    Gap {
        /// Packet identifier.
        pid: u16,

        /// Expected continuity counter.
        expected: u8,

        /// Received continuity counter.
        found: u8,
    },

    /// A section of the directory or a map could not be used.
    #[error("PID {pid}: {reason}")]
    Section {
        /// Packet identifier of the table.
        pid: u16,

        /// Why the section was lost.
        reason: SectionError,
    },

    /// No complete, current program association table was found.
    #[error("no current program directory in the part read")]
    NoDirectory,

    /// Number of listed programs for which no map was found.
    #[error("program maps missing in the part read: {0}")]
    MissingMaps(usize),

    /// Maps assign different stream types to the same PID.
    #[error("conflicting stream types on PID {0}")]
    Conflict(u16),

    /// The selected PID cannot be tied to the same program throughout extraction.
    #[error("cannot follow PID {0} under the same program assignment")]
    Assignment(u16),

    /// A signalled counter jump can interrupt a stream even at a PES boundary.
    #[error("discontinuity with a counter jump on PID {0}")]
    Interrupted(u16),

    /// Conditional access descriptors can apply to only part of a broadcast.
    #[error("PID {0} signals conditional access")]
    ConditionalAccess(u16),

    /// Other tracks can have payload even if the selected one does not.
    #[error("no elementary payload on PID {0}")]
    NoPayload(u16),

    /// A change in stream identity, or a different kind than the program map indicates.
    #[error("unexpected PES stream ID {id:#04x} on PID {pid}")]
    StreamId {
        /// Elementary packet identifier.
        pid: u16,

        /// Stream ID in the PES header.
        id: u8,
    },

    /// An elementary payload cannot be recovered intact.
    #[error("PID {pid}: {reason}")]
    Pes {
        /// Elementary packet identifier.
        pid: u16,

        /// What went wrong while following the PES.
        reason: media_mpegts::PesError,
    },
}

impl MpegTsFault {
    fn of_sequence(pid: u16, sequence: Sequence) -> Option<Self> {
        match sequence {
            Sequence::Gap { expected, found } => Some(Self::Gap {
                pid,
                expected,
                found,
            }),
            Sequence::Damaged => Some(Self::Damaged(pid)),
            _ => None,
        }
    }
}

/// Information common to the program maps sharing a PID.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Elementary {
    /// Packet identifier in every map that lists this stream.
    pid: u16,

    /// Absent if maps disagree.
    stream_type: Option<u8>,

    /// First language, if unambiguous across maps.
    language: Option<String>,

    /// A conditional access descriptor or scrambled payload was seen.
    protected: bool,
}

/// State that belongs to one broadcast while we wait for program maps.
#[derive(Default)]
struct Opening {
    /// Current tables and any partial replacements.
    programs: Programs,

    /// Programs whose current maps contain at least one stream.
    nonempty: BTreeSet<u16>,

    /// Scrambled packets seen on the current transport.
    scrambled: BTreeSet<u16>,
}

impl Opening {
    /// A later section can replace a usable map even within the same packet.
    fn push(
        &mut self,
        reader: &mut Reader,
        at: u64,
        packet: &Packet<'_>,
        sequence: Sequence,
        notes: &mut Notes,
    ) -> Option<MpegTs> {
        let pid = packet.pid();
        let fault = MpegTsFault::of_sequence(pid, sequence);
        if let Some(kind) = fault {
            notes.damaged(Fault::MpegTs { at, kind });
        }
        if packet.scrambling() != 0 && !packet.damaged() {
            self.scrambled.insert(pid);
        }

        let mut before = self
            .programs
            .associations()
            .first()
            .map(Association::transport_stream_id);
        let mut first = None;
        reader.update_programs(&mut self.programs, packet, sequence, |programs, change| {
            if first.is_some() {
                return;
            }
            match change {
                Ok(Change::Association) => {
                    let current = programs
                        .associations()
                        .first()
                        .map(Association::transport_stream_id);
                    if before.is_some() && before != current {
                        self.scrambled.clear();
                    }
                    before = current;
                    self.nonempty
                        .retain(|&number| programs.map(number).is_some());
                }
                Ok(Change::Map(program)) => {
                    let number = program.number;
                    let map = programs.map(number);
                    if map.is_some_and(|m| m.streams().next().is_some()) {
                        self.nonempty.insert(number);
                    } else {
                        self.nonempty.remove(&number);
                    }
                }
                Ok(_) => {}
                Err(reason) => {
                    let kind = MpegTsFault::Section { pid, reason };
                    notes.damaged(Fault::MpegTs { at, kind });
                }
            }
            if !self.nonempty.is_empty() && programs.all_mapped() {
                first = Some(MpegTs::snapshot(
                    programs,
                    &self.scrambled,
                    at + Packet::SIZE as u64,
                    notes,
                ));
            }
        });
        first
    }
}

impl MpegTs {
    /// Limit the search even when one of many programs never appears.
    const LIMIT: u64 = (16 << 20) / Packet::SIZE as u64 * Packet::SIZE as u64;

    /// At most three packets suffice, even if the second sync byte was lost.
    pub(crate) const PROBE: u64 = 3 * Packet::SIZE as u64;

    pub(crate) fn candidate(start: &[u8]) -> bool {
        start.first() == Some(&0x47)
    }

    pub(crate) fn may_start_with(start: &[u8]) -> bool {
        Self::candidate(start)
            && start
                .as_chunks::<{ Packet::SIZE }>()
                .0
                .iter()
                .take(3)
                .filter(|packet| Packet::read(packet.as_slice()).is_ok())
                .nth(1)
                .is_some()
    }

    /// Sections of the current PAT in section order.
    #[must_use]
    pub fn associations(&self) -> &[Association] {
        &self.associations
    }

    /// Programs in directory order, excluding the network entry.
    pub fn entries(&self) -> impl Iterator<Item = Program> + '_ {
        self.associations
            .iter()
            .flat_map(Association::entries)
            .filter(|p| !p.is_network())
    }

    /// PID carrying network information, if the directory names one.
    #[must_use]
    pub fn network_pid(&self) -> Option<u16> {
        self.associations
            .iter()
            .flat_map(Association::entries)
            .find(|p| p.is_network())
            .map(|p| p.pid)
    }

    /// Map for a program number. An incomplete recording can lack some maps.
    #[must_use]
    pub fn map(&self, number: u16) -> Option<&ProgramMap> {
        self.maps.get(&number)
    }

    /// Track index for an elementary PID, regardless of program.
    #[must_use]
    pub fn track_index(&self, pid: u16) -> Option<u32> {
        self.indices.get(&pid).copied()
    }

    /// Elementary PID of a track.
    #[must_use]
    pub fn pid(&self, track: u32) -> Option<u16> {
        self.streams.get(track as usize).map(|s| s.pid)
    }

    pub(crate) fn read(
        input: &mut Input<'_>,
        notes: &mut Notes,
    ) -> Result<(Self, Coverage), ErrorKind> {
        let mut reader = Reader::new(input.len);
        let mut opening = Opening::default();
        let mut end = 0;
        let coverage = loop {
            if end < input.len && end == Self::LIMIT {
                break Coverage::UpTo { at: end };
            }
            match reader.read(input.at, &input.bytes) {
                Ok(Step::Need(range)) => {
                    input.get(range)?;
                }
                Ok(Step::Packet {
                    at,
                    packet,
                    sequence,
                }) => {
                    end = at + Packet::SIZE as u64;
                    if let Some(stored) = opening.push(&mut reader, at, &packet, sequence, notes) {
                        let coverage = if end == input.len {
                            Coverage::Whole
                        } else {
                            Coverage::UpTo { at: end }
                        };
                        return Ok((stored, coverage));
                    }
                }
                Ok(Step::Skipped { at, reason, .. }) => {
                    notes.damaged(Fault::MpegTs {
                        at,
                        kind: MpegTsFault::Packet(reason),
                    });
                    end = at + Packet::SIZE as u64;
                }
                Ok(Step::Done) => {
                    for (pid, reason) in opening.programs.finish() {
                        let kind = MpegTsFault::Section { pid, reason };
                        notes.damaged(Fault::MpegTs { at: end, kind });
                    }
                    break Coverage::Whole;
                }
                Ok(_) => {
                    return Err(std::io::Error::other("unsupported transport reader event").into());
                }
                Err(error) => {
                    break Coverage::Stopped(Fault::MpegTs {
                        at: error.at,
                        kind: MpegTsFault::Packet(error.reason),
                    });
                }
            }
        };
        let programs = &opening.programs;
        let stored = Self::snapshot(programs, &opening.scrambled, end, notes);
        let missing = programs.entries().count() - stored.maps.len();
        let incomplete = if programs.associations().is_empty() {
            Some(MpegTsFault::NoDirectory)
        } else if missing != 0 {
            Some(MpegTsFault::MissingMaps(missing))
        } else {
            None
        };
        if stored.streams.is_empty() {
            let fault = match coverage {
                Coverage::Stopped(fault) => Some(fault),
                _ => incomplete.map(|kind| Fault::MpegTs { at: end, kind }),
            };
            return Err(ErrorKind::without_tracks(
                fault,
                !stored.maps.is_empty(),
                notes,
            ));
        }
        if let Some(kind) = incomplete {
            match coverage {
                Coverage::Whole => notes.damaged(Fault::MpegTs { at: end, kind }),
                Coverage::UpTo { .. } | Coverage::Stopped(_) => {
                    notes.push(Note::MissingProgramMaps {
                        searched: end,
                        count: missing as u64,
                    });
                }
            }
        }
        Ok((stored, coverage))
    }

    /// Resolve shared PIDs only after all directory changes in the prefix.
    fn snapshot(
        programs: &Programs,
        scrambled: &BTreeSet<u16>,
        at: u64,
        notes: &mut Notes,
    ) -> Self {
        let mut result = Self {
            associations: programs.associations().to_vec(),
            maps: BTreeMap::new(),
            streams: Vec::new(),
            indices: BTreeMap::new(),
        };
        for entry in programs.entries() {
            let Some(map) = programs.map(entry.number) else {
                continue;
            };
            let protected = map.descriptors().any(|d| d.tag == 9);
            for stream in map.streams() {
                let pid = stream.pid;
                let element = Elementary::new(stream, protected || scrambled.contains(&pid));
                match result.indices.entry(pid) {
                    Entry::Vacant(vacant) => {
                        // There are only 13 bits of PID.
                        vacant.insert(u32::try_from(result.streams.len()).expect("13-bit PIDs"));
                        result.streams.push(element);
                    }
                    Entry::Occupied(index) => {
                        let prior = &mut result.streams[*index.get() as usize];
                        if prior.stream_type.is_some() && prior.stream_type != element.stream_type {
                            prior.stream_type = None;
                            notes.damaged(Fault::MpegTs {
                                at,
                                kind: MpegTsFault::Conflict(pid),
                            });
                        }
                        if prior.language != element.language {
                            prior.language = None;
                        }
                        prior.protected |= element.protected;
                    }
                }
            }
            result.maps.insert(entry.number, map.clone());
        }
        result
    }

    pub(crate) fn describe(&self) -> Vec<Track> {
        self.streams
            .iter()
            .zip(0..)
            .map(|(stream, i)| stream.describe(i))
            .collect()
    }
}

impl Elementary {
    fn new(mut stream: Stream<'_>, protected: bool) -> Self {
        Self {
            pid: stream.pid,
            stream_type: Some(stream.stream_type),
            language: Self::language(stream.descriptors.clone()),
            protected: protected || stream.descriptors.any(|d| d.tag == 9),
        }
    }

    /// The first ISO 639 entry. All entries, including the audio type, remain in the map.
    //~ models itu-t-h222-0#2.6.18
    fn language(mut descriptors: Descriptors<'_>) -> Option<String> {
        let data = descriptors.find(|d| d.tag == 10)?.data;
        if data.len() % 4 != 0 {
            return None;
        }
        let code = data.get(..3)?;
        if !code.iter().all(u8::is_ascii_alphabetic) || code.eq_ignore_ascii_case(b"und") {
            return None;
        }
        Some(std::str::from_utf8(code).ok()?.to_owned())
    }

    /// Use only stream types with a defined meaning here. In particular,
    /// private data and private stream types cannot establish a codec.
    //~ models itu-t-h222-0#2.4.4.10
    fn describe(&self, index: u32) -> Track {
        let (kind, codec) = match self.stream_type {
            Some(0x01) => (Kind::Video, Codec::Mpeg1),
            Some(0x02) => (Kind::Video, Codec::Mpeg2),
            Some(0x03 | 0x04) => (Kind::Audio, Codec::MpegAudio),
            Some(0x0f) => (Kind::Audio, Codec::Aac),
            Some(0x10) => (Kind::Video, Codec::Mpeg4),
            Some(0x11 | 0x1c) => (Kind::Audio, Codec::Other),
            Some(0x1b) => (Kind::Video, Codec::H264),
            Some(0x1d) => (Kind::Subtitle, Codec::Other),
            Some(0x24) => (Kind::Video, Codec::H265),
            Some(0x33) => (Kind::Video, Codec::H266),
            _ => (Kind::Other, Codec::Other),
        };
        let stored_name = self.stream_type.map_or_else(
            || "conflicting types".to_owned(),
            |ty| format!("0x{ty:02x}"),
        );
        let setup = Setup {
            codec,
            stored_name,
            codec_string: None,
            packing: if self.protected {
                Packing::Unknown
            } else {
                Packing::Whole
            },
            external: false,
            picture: None,
            sound: None,
        };
        Track {
            index,
            kind,
            setups: vec![setup],
            language: self.language.clone(),
            name: None,
            start: None,
            length: None,
            frame_rate: None,
        }
    }
}
