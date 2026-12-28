//! What comes before the frames of a new file.

use alloc::vec::Vec;
use core::ops::Range;

use media_types::Packet;

use crate::encode::Atoms;
use crate::field::Notes;
use crate::lane::Lane;
use crate::preface::Kept;
use crate::timeline::Timeline;
use crate::{Atom, Code, Preface, Reader, TrackPreface, WriteError};

/// Works out a new file from the packets that are to be in it.
///
/// Tell it every packet first, in the order that their bytes are to have in the new file. Then
/// [`finish`](Self::finish) gives the start of the file, and says which bytes to put after it.
/// Nothing written has to be changed later, so the file can go to a pipe, and it plays while it is
/// still arriving.
#[derive(Debug)]
pub struct Index {
    preface: Preface,

    lanes: Vec<Lane>,

    pieces: Vec<Piece>,

    gaps: Vec<Gap>,

    /// Size of all frames so far.
    size: u64,

    /// Size of all tables, or somewhat more.
    tables: u64,

    /// Track of the last packet.
    last: Option<u32>,
}

/// A new file, ready to be written.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Plan {
    /// Everything in the file that does not come from the source, one after the other.
    pub bytes: Vec<u8>,

    /// The file in order: each has the next few of the new bytes and then some of the source. What is left of
    /// `bytes` after the last one ends the file.
    pub pieces: Vec<Piece>,

    /// Atoms of the source that are not in the new file, because what they say may not hold there. Of
    /// one inside `tref`, some of its tracks may still be there.
    pub left_out: Vec<Atom>,

    /// Where time was moved to the sample before.
    pub gaps: Vec<Gap>,
}

/// The next part of a new file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    /// How many of the new bytes come first.
    pub new: usize,

    /// The track that the rest belongs to, as given to [`Index::add`].
    pub track: u32,

    /// Which bytes come then, in the file that the track comes from.
    pub range: Range<u64>,
}

/// A stretch of time that no packet covers, or that two do. Or one at the end of a packet of uncompressed
/// sound that lasts longer or shorter than its sound. MP4 without fragments can't say any of
/// these, so the last sample before it is made to last longer or shorter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gap {
    /// The track it is in, as given to [`Index::add`].
    pub track: u32,

    /// Packet time that the sample before it ended at.
    pub at: i64,

    /// How many ticks later the next one starts. Negative if that is earlier.
    pub ticks: i64,
}

impl Index {
    /// Starts a file with these tracks. They are numbered from 0 in this order.
    ///
    /// They name each other by ID in `tref`. So if they come from more than one file, a name can now be
    /// that of another track, and nothing says so.
    ///
    /// # Errors
    /// If there are none, or more than 4096, or two have the same ID. If one is from a
    /// [`NewTrack`](crate::NewTrack) and the file is a `QuickTime` one, where some of it would have another form.
    pub fn new(preface: Preface, tracks: Vec<TrackPreface>) -> Result<Self, WriteError> {
        if tracks.is_empty() {
            return Err(WriteError::Missing(Code::TRAK));
        }
        if tracks.len() > Reader::MAX_TRACKS {
            return Err(WriteError::TooMany(Code::TRAK));
        }
        let mut ids: Vec<_> = tracks.iter().map(|track| track.id).collect();
        ids.sort_unstable();
        if let Some(pair) = ids.windows(2).find(|pair| pair[0] == pair[1]) {
            return Err(WriteError::DuplicateTrack(pair[0]));
        }
        if preface.is_quicktime() && tracks.iter().any(|track| track.is_new) {
            return Err(WriteError::Unstorable(Code::HDLR));
        }
        Ok(Self {
            preface,
            lanes: tracks.into_iter().map(Lane::new).collect(),
            pieces: Vec::new(),
            gaps: Vec::new(),
            size: 0,
            tables: 0,
            last: None,
        })
    }

    /// Adds a packet to `track`, after all that were added before. Packets of one track have to come
    /// in decode order. `packet.track` is not looked at.
    ///
    /// To put sound next to the pictures it goes with, add packets as they come in the source,
    /// or by time.
    ///
    /// # Errors
    /// If MP4 can't store it as it is, or the tables have no room for more. Nothing has changed then.
    pub fn add(&mut self, track: u32, packet: &Packet) -> Result<(), WriteError> {
        let lane = self.lanes.get_mut(track as usize);
        let lane = lane.ok_or(WriteError::UnknownTrack(track))?;
        let size = self.size.checked_add(packet.payload.stored_len());
        // Leaves room for what comes before the frames.
        let size = size.filter(|&size| size <= i64::MAX.unsigned_abs());
        let size = size.ok_or(WriteError::TooLarge(Code::MDAT))?;
        if self.tables > Reader::MAX_MOVIE {
            return Err(WriteError::TooLarge(Code::MOOV));
        }
        let before = lane.tables_len();
        let gaps = lane.add(packet)?;
        lane.place(packet, self.size, self.last == Some(track));
        self.tables += lane.tables_len() - before;
        let gaps = gaps.into_iter().filter(|&(_, ticks)| ticks != 0);
        let gaps = gaps.map(|(at, ticks)| Gap { track, at, ticks });
        self.gaps.extend(gaps);
        for range in packet.payload.ranges().filter(|range| !range.is_empty()) {
            match self.pieces.last_mut() {
                Some(last) if last.track == track && last.range.end == range.start => {
                    last.range.end = range.end;
                }
                _ => self.pieces.push(Piece {
                    new: 0,
                    track,
                    range,
                }),
            }
        }
        self.size = size;
        self.last = Some(track);
        Ok(())
    }

    /// Works out the file.
    ///
    /// # Errors
    /// If MP4 can't state an edit or a time for these packets, or `moov` would be over the 256 MiB that a
    /// [`Reader`] takes, or have more edits and other atoms in it than the 65,535 that it lists.
    pub fn finish(mut self) -> Result<Plan, WriteError> {
        let ids: Vec<_> = self.lanes.iter().map(Lane::id).collect();
        let mut left_out = Vec::new();
        for lane in &mut self.lanes {
            lane.settle(&ids, &mut left_out);
        }
        let timelines = self.lanes.iter().map(Lane::timeline);
        let timelines: Vec<_> = timelines.collect::<Result<_, _>>()?;
        let listed = self.lanes.iter().map(Lane::listed);
        let edits = timelines.iter().map(Timeline::count);
        let listed: usize = listed.chain(edits).sum();
        if listed + self.preface.kept.len() >= Notes::MAX {
            return Err(WriteError::TooMany(Code::ELST));
        }
        let clock = Timeline::clock(self.preface.clock, &timelines)?;
        let tracks = self.lanes.iter().zip(&timelines);
        let durations = tracks.clone();
        let durations = durations.map(|(lane, timeline)| lane.duration(timeline, clock));
        let durations: Vec<_> = durations.collect::<Result<_, _>>()?;

        let kept: usize = self.preface.kept.iter().map(Kept::len).sum();
        let own = (1024 + kept + self.preface.header.len()) as u64;
        let sizes = tracks.clone().map(|(lane, timeline)| lane.len(timeline));
        if own + sizes.sum::<u64>() > Reader::MAX_MOVIE {
            return Err(WriteError::TooLarge(Code::MOOV));
        }

        let quicktime = self.preface.is_quicktime();
        let longest = durations.iter().copied().max().unwrap_or(0);
        let last_id = ids.iter().copied().max().unwrap_or(0);
        let head = |frames: u64, wide: bool| {
            let mut out = Atoms::default();
            self.preface.write_file_type(&mut out);
            let moov = out.open(Code::MOOV);
            self.preface.write_header(&mut out, clock, longest, last_id);
            for ((lane, timeline), &duration) in tracks.clone().zip(&durations) {
                let times = (clock, duration);
                lane.write(&mut out, timeline, times, (frames, wide), quicktime);
            }
            Kept::write_all(&self.preface.kept, &mut out);
            out.close(moov);
            out.start_data(self.size, wide);
            out.into_bytes()
        };
        // Its length does not depend on where the frames are, so it is known after one try. The short
        // form can't even be tried if the frames alone are too much for it.
        let limit = u64::from(u32::MAX);
        let mut wide = self.size > limit - 8;
        let mut frames = head(0, wide).len() as u64;
        if !wide && frames + self.size > limit {
            wide = true;
            frames = head(0, wide).len() as u64;
        }
        let bytes = head(frames, wide);
        if let Some(first) = self.pieces.first_mut() {
            first.new = bytes.len();
        }
        Ok(Plan {
            bytes,
            pieces: self.pieces,
            left_out,
            gaps: self.gaps,
        })
    }
}
