//! The fragments of a new file, each of them final as soon as it is closed.

use alloc::collections::BTreeSet;
use alloc::vec::Vec;
use core::mem;
use core::ops::{BitOr, Range, Shl};

use media_types::Span;

use crate::encode::Atoms;
use crate::lane::Lane;
use crate::{Code, Piece, WriteError};

/// Fragments that are closed, and the frames of the one that is open.
///
/// It knows nothing of what comes before the first one. All places in a fragment count from its own start.
#[derive(Debug)]
pub(crate) struct Fragments {
    /// Every `moof`, and the start of the `mdat` after it.
    bytes: Vec<u8>,

    /// The first of a fragment comes after its new bytes.
    pieces: Vec<Piece>,

    closed: Vec<Closed>,

    /// For each track, what the open one has of it.
    open: Vec<Vec<Range<u64>>>,

    /// The tracks that it has any samples of.
    used: BTreeSet<u32>,

    /// How many ranges those are.
    ranges: usize,

    /// How many samples the open one has.
    samples: u32,

    /// The track that `sidx` is about.
    main: usize,

    /// New bytes that belong to no piece yet.
    pending: usize,
}

/// A fragment that nothing is added to any more.
#[derive(Clone, Copy, Debug)]
struct Closed {
    size: u64,

    /// Of the track that `sidx` is about, if it has any samples there.
    start: Option<Start>,
}

/// How a track goes on in a fragment.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Start {
    /// The earliest that anything of it is shown, from 0 on.
    pub(crate) at: u64,

    /// Whether decoding can start with the first sample.
    pub(crate) key: bool,

    /// Whether that one is also the first to be shown.
    pub(crate) leads: bool,

    /// Whether an earlier fragment still presents a sample at this start.
    pub(crate) overlaps: bool,
}

/// What `sidx` says of some fragments in a row.
#[derive(Clone, Copy, Debug)]
struct Segment {
    size: u64,
    start: Start,
}

impl Fragments {
    /// Most memory that they may take.
    pub(crate) const MOST_MEMORY: usize = 1 << 30;

    /// Most bytes of data in one. Places in it have 31 bits.
    pub(crate) const MOST_BYTES: u64 = 1 << 30;

    /// Most samples in a packet, and the number from which on a fragment takes no more packets. So there are fewer
    /// than twice as many. At 16 bytes each, what describes them has 12 MiB. That leaves 4 of the 16 that a
    /// [`Reader`](crate::Reader) takes, for up to 65,535 groups of 32 bytes and 4096 tracks of about 100.
    pub(crate) const MOST_SAMPLES: u32 = 3 << 17;

    /// Most entries that `sidx` can have.
    const MOST_SEGMENTS: usize = u16::MAX as usize;

    pub(crate) fn new(lanes: &[Lane]) -> Self {
        let main = lanes.iter().position(Lane::is_video).unwrap_or(0);
        Self {
            bytes: Vec::new(),
            pieces: Vec::new(),
            closed: Vec::new(),
            open: lanes.iter().map(|_| Vec::new()).collect(),
            used: BTreeSet::new(),
            ranges: 0,
            samples: 0,
            main,
            pending: 0,
        }
    }

    /// How much memory this takes.
    pub(crate) const fn memory(&self) -> usize {
        let ranges = (self.pieces.len() + self.ranges) * size_of::<Piece>();
        let closed = self.closed.len() * size_of::<Closed>();
        self.bytes.len() + ranges + closed
    }

    /// Whether the open one takes no more packets.
    pub(crate) const fn is_full(&self) -> bool {
        self.samples >= Self::MOST_SAMPLES
    }

    /// Adds a packet of `track` to the open one, which became so many samples and is in these places.
    pub(crate) fn add(
        &mut self,
        track: u32,
        samples: u32,
        ranges: impl Iterator<Item = Range<u64>>,
    ) {
        self.samples += samples;
        self.used.insert(track);
        let own = &mut self.open[track as usize];
        for range in ranges.filter(|range| !range.is_empty()) {
            match own.last_mut() {
                Some(last) if last.end == range.start => last.end = range.end,
                _ => {
                    own.push(range);
                    self.ranges += 1;
                }
            }
        }
    }

    /// Writes `mvex`, which says that there are fragments, and that the movie lasts `duration` ticks of its clock.
    pub(crate) fn announce(out: &mut Atoms, lanes: &[Lane], duration: u64) {
        let mvex = out.open(Code::MVEX);
        let mehd = out.open(Code::MEHD);
        let wide = u32::try_from(duration).is_err();
        out.raw(&[u8::from(wide), 0, 0, 0]);
        out.time(duration, wide);
        out.close(mehd);
        for lane in lanes {
            let trex = out.open(Code::TREX);
            // Every fragment says these for itself: the entry, and how long and large a sample is, and its flags.
            out.words(&[0, lane.id(), 1, 0, 0, 0]);
            out.close(trex);
        }
        out.close(mvex);
    }

    /// Ends the open one, whose samples `lanes` have. Its frames take `size` bytes, which is under 2 GiB
    /// together with what describes them.
    pub(crate) fn close(&mut self, lanes: &mut [Lane], size: u64) {
        if self.samples == 0 {
            return;
        }
        let number = u32::try_from(self.closed.len() + 1).expect("each takes memory");
        let write = |frames: u64| {
            let mut out = Atoms::default();
            let moof = out.open(Code::MOOF);
            let mfhd = out.open(Code::MFHD);
            out.word(0);
            out.word(number);
            out.close(mfhd);
            let mut at = frames;
            for &track in &self.used {
                let lane = &lanes[track as usize];
                at += lane.write_fragment(&mut out, at);
            }
            out.close(moof);
            out.start_data(size, false);
            out.into_bytes()
        };
        // Its length does not depend on where the frames are.
        let length = write(0).len();
        let new = write(length as u64);
        self.closed.push(Closed {
            size: length as u64 + size,
            start: lanes[self.main].fragment_start(),
        });
        self.bytes.extend(new);
        self.pending += length;
        for track in mem::take(&mut self.used) {
            let ranges = &mut self.open[track as usize];
            self.pieces.extend(ranges.drain(..).map(|range| Piece {
                new: mem::take(&mut self.pending),
                track,
                range,
            }));
            lanes[track as usize].close_fragment();
        }
        self.ranges = 0;
        self.samples = 0;
    }

    /// Writes `sidx`, by which a player finds the fragment for a time without reading all of them. There is
    /// none if it can't say how large or how long they are.
    pub(crate) fn write_index(&self, out: &mut Atoms, lanes: &[Lane]) {
        let Some(main) = lanes.get(self.main) else {
            return;
        };
        let segments = self.segments();
        let Some(first) = segments.first() else {
            return;
        };
        let ends = segments.iter().skip(1).map(|next| next.start.at);
        let ends = ends.chain([main.shown_until()]);
        let rows = segments.iter().zip(ends).map(|(segment, end)| {
            let size = i32::try_from(segment.size).ok()?.cast_unsigned();
            let length = u32::try_from(end.checked_sub(segment.start.at)?).ok()?;
            // That decoding can start there, and in which of six ways: the first is the simplest, and 0 leaves
            // it open.
            let Start { key, leads, .. } = segment.start;
            let access = u32::from(key).shl(31_u32);
            Some([
                size,
                length,
                access.bitor(u32::from(key && leads).shl(28_u32)),
            ])
        });
        let Some(rows) = rows.collect::<Option<Vec<_>>>() else {
            return;
        };
        let sidx = out.open(Code::SIDX);
        out.raw(&[1, 0, 0, 0]);
        out.word(main.id());
        out.word(main.clock().ticks_per_second());
        out.time(first.start.at, true);
        // The first one starts right after this atom.
        out.time(0, true);
        out.count(rows.len());
        for row in rows {
            out.words(&row);
        }
        out.close(sidx);
    }

    /// Each group after the first starts with a fragment of the main
    /// track. None shows anything due before the preceding group.
    fn groups(&self) -> Vec<Segment> {
        let mut segments: Vec<Segment> = Vec::new();
        let mut before = 0;
        for closed in &self.closed {
            let Some(mut start) = closed.start else {
                *segments
                    .last_mut()
                    .map_or(&mut before, |last| &mut last.size) += closed.size;
                continue;
            };
            let mut size = mem::take(&mut before) + closed.size;
            while let Some(last) = segments.pop_if(|last| start.at <= last.start.at) {
                size += last.size;
                start = Start {
                    at: start.at,
                    leads: last.start.leads && start.at == last.start.at,
                    ..last.start
                };
            }
            segments.push(Segment { size, start });
        }
        segments
    }

    /// Only the `sidx` box limits the number of entries to 16 bits.
    fn segments(&self) -> Vec<Segment> {
        let segments = self.groups();
        let step = segments.len().div_ceil(Self::MOST_SEGMENTS).max(1);
        let joined = segments.chunks(step).map(|some| Segment {
            size: some.iter().map(|segment| segment.size).sum(),
            start: some[0].start,
        });
        joined.collect()
    }

    /// Byte ranges for a playlist. Each interior boundary is timed on
    /// the main track. Include leading waits and the tails of other tracks
    /// even though sidx describes only the main track.
    pub(crate) fn ranges(
        &self,
        first: u64,
        lanes: &[Lane],
        durations: &[u64],
        end: Span,
    ) -> Result<Vec<crate::Segment>, WriteError> {
        let main = &lanes[self.main];
        let groups = self.groups();
        let initial = groups.first().ok_or(WriteError::Missing(Code::TRUN))?;
        if main.is_video() && !initial.start.key {
            return Err(WriteError::NonSync);
        }
        if end.ticks == 0 {
            return Err(WriteError::TimeRange);
        }

        let mut media = Vec::new();
        let mut at = first;
        let mut start = first;
        for group in groups {
            // For any track a merge can move the earliest presentation
            // before the sample that starts the group. Then its original
            // boundary is no longer a safe place to split.
            let sync = !main.is_video() || group.start.key;
            if at > start && sync && group.start.leads && !group.start.overlaps {
                let boundary = main
                    .boundary(group.start.at, end.clock)
                    .ok_or(WriteError::TimeRange)?;

                // A forced break in edit-list preroll or padding cannot
                // define another positive presentation interval.
                if boundary > 0 && boundary < durations[self.main] {
                    media.push(crate::Segment {
                        bytes: start..at,
                        end: Span::new(boundary, end.clock),
                    });
                    start = at;
                }
            }
            at = at
                .checked_add(group.size)
                .ok_or(WriteError::TooLarge(Code::MDAT))?;
        }
        media.push(crate::Segment {
            bytes: start..at,
            end,
        });
        Ok(media)
    }

    /// All of the fragments' new bytes, and the pieces of the file from there on.
    pub(crate) fn into_parts(self) -> (Vec<u8>, Vec<Piece>) {
        (self.bytes, self.pieces)
    }
}
