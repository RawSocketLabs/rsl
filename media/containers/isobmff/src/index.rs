//! What comes before the frames of a new file.

use alloc::vec::Vec;
use core::ops::Range;

use media_types::{Packet, Span};

use crate::encode::Atoms;
use crate::field::Notes;
use crate::lane::Lane;
use crate::moof::Fragments;
use crate::preface::Kept;
use crate::timeline::Timeline;
use crate::{Atom, Code, Preface, Reader, TrackPreface, WriteError};

/// Works out a new file from the packets that are to be in it.
///
/// Tell it every packet first, in the order that their bytes are to have in the new file. Then
/// [`finish`](Self::finish) gives the start of the file, and says which bytes to put after it.
/// Nothing written has to be changed later, so the file can go to a pipe, and it plays while it is
/// still arriving.
///
/// A file can also be in fragments, for programs that take video a few seconds at a time, such as browsers: use
/// [`fragmented`](Self::fragmented) instead of [`new`](Self::new), and [`start_fragment`](Self::start_fragment)
/// wherever one is to begin. It has the same samples at the same times.
#[derive(Debug)]
pub struct Index {
    preface: Preface,

    lanes: Vec<Lane>,

    pieces: Vec<Piece>,

    gaps: Vec<Gap>,

    /// Those of a file that has them. The open one is in `lanes`.
    fragments: Option<Fragments>,

    /// Size of all frames so far, or of those in the open fragment.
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

/// Byte ranges of a fragmented MP4 made by [`Index::finish_streaming`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Segments {
    /// The file type and movie boxes that initialize every segment.
    pub initialization: Range<u64>,

    /// In playback order, each covering one or more complete fragments.
    pub media: Vec<Segment>,
}

/// A group of fragments that can be fetched in one request.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Segment {
    /// Absolute file offsets, end excluded.
    pub bytes: Range<u64>,

    /// Presentation time at the end of this segment, in the movie clock.
    /// The first starts at zero. Subtract adjacent boundaries to get durations.
    pub end: Span,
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
/// sound that lasts longer or shorter than its sound. MP4 can't say any of
/// these, so the last sample before it is made to last longer or shorter. If that is in a fragment that has
/// ended, a later start is taken to mean the same, and for an earlier one the next sample is made shorter.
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
        Self::check(&preface, &tracks)?;
        let lanes = tracks.into_iter().map(Lane::new).collect();
        Ok(Self::with(preface, lanes))
    }

    /// Finds out whether these tracks can be in one file.
    fn check(preface: &Preface, tracks: &[TrackPreface]) -> Result<(), WriteError> {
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
        Ok(())
    }

    const fn with(preface: Preface, lanes: Vec<Lane>) -> Self {
        Self {
            preface,
            lanes,
            pieces: Vec::new(),
            gaps: Vec::new(),
            fragments: None,
            size: 0,
            tables: 0,
            last: None,
        }
    }

    /// The same for a file with fragments. Its tracks have to come one after another from the start, so of
    /// their edits there may be one that plays, and one before it that is empty.
    ///
    /// A browser given such a file goes by the times in its fragments and looks at no more than where the first
    /// edit starts. So an empty edit is turned into later times where that comes to the same, which is if
    /// no packet starts before what is to be shown.
    ///
    /// Of what `stbl` says about samples by their number, only groups can be kept that all of them are in.
    ///
    /// A packet may have up to 1 GiB and 393,216 samples then. One that decodes before the last one ends makes that
    /// shorter, as in any file. But if a fragment ended in between, it is itself made shorter, so there it may not
    /// overlap by more than it lasts. All fragments together may take up to 1 GiB besides the frames.
    ///
    /// # Errors
    /// The same as for [`new`](Self::new), and if a track has other edits, or the file is a `QuickTime` one, which
    /// has no fragments.
    pub fn fragmented(mut preface: Preface, tracks: Vec<TrackPreface>) -> Result<Self, WriteError> {
        Self::check(&preface, &tracks)?;
        preface.add_fragments()?;
        let lanes = tracks.into_iter().map(Lane::fragmented);
        let mut index = Self::with(preface, lanes.collect::<Result<_, _>>()?);
        index.fragments = Some(Fragments::new(&index.lanes));
        Ok(index)
    }

    /// Ends the open fragment, so that the next packet starts another. It does nothing if there is none open, or
    /// the file has no fragments.
    ///
    /// Playing can start at a fragment only if its first picture is a key frame, so this is best called just
    /// before one. How often is up to the caller: every few seconds is common.
    pub fn start_fragment(&mut self) {
        if let Some(fragments) = &mut self.fragments {
            fragments.close(&mut self.lanes, self.size);
            self.size = 0;
        }
    }

    /// Adds a packet to `track`, after all that were added before. Packets of one track have to come
    /// in decode order. `packet.track` is not looked at.
    ///
    /// To put sound next to the pictures it goes with, add packets as they come in the source,
    /// or by time.
    ///
    /// # Errors
    /// If MP4 can't store it as it is, or the tables have no room for more. Nothing has changed then, except
    /// that a fragment may have ended.
    pub fn add(&mut self, track: u32, packet: &Packet) -> Result<(), WriteError> {
        if self.needs_fragment(track, packet)? {
            self.start_fragment();
        }
        let lane = &mut self.lanes[track as usize];
        let size = self.size.checked_add(packet.payload.stored_len());
        // Leaves room for what comes before the frames.
        let size = size.filter(|&size| size <= i64::MAX.unsigned_abs());
        let size = size.ok_or(WriteError::TooLarge(Code::MDAT))?;
        if self.tables > Reader::MAX_MOVIE {
            return Err(WriteError::TooLarge(Code::MOOV));
        }
        let before = lane.tables_len();
        let gaps = lane.add(packet)?;
        if self.fragments.is_none() {
            lane.place(packet, self.size, self.last == Some(track));
            self.tables += lane.tables_len() - before;
        }
        let gaps = gaps.into_iter().filter(|&(_, ticks)| ticks != 0);
        let gaps = gaps.map(|(at, ticks)| Gap { track, at, ticks });
        self.gaps.extend(gaps);
        self.size = size;
        self.last = Some(track);
        if let Some(fragments) = &mut self.fragments {
            fragments.add(track, lane.latest(), packet.payload.ranges());
            return Ok(());
        }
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
        Ok(())
    }

    /// Whether [`Self::add`] would close the current fragment before adding
    /// this packet. The decision uses the packet size, sample description
    /// and capacity of the fragment. It does not consume the packet or
    /// validate its timing. A file without fragments always returns false
    /// for a known track.
    ///
    /// An encoder can use this before committing a dependent picture
    /// to a file whose fragments must start at keyframes.
    ///
    /// # Errors
    ///
    /// If the track is unknown, the packet alone exceeds the fragment size
    /// limit, or the fragment tables already exceed their memory limit.
    pub fn needs_fragment(&self, track: u32, packet: &Packet) -> Result<bool, WriteError> {
        let lane = self
            .lanes
            .get(track as usize)
            .ok_or(WriteError::UnknownTrack(track))?;
        let Some(fragments) = &self.fragments else {
            return Ok(false);
        };
        let memory = fragments.memory() + self.gaps.len() * size_of::<Gap>();
        if memory > Fragments::MOST_MEMORY {
            return Err(WriteError::TooLarge(Code::MOOF));
        }
        let size = packet.payload.stored_len();
        if size > Fragments::MOST_BYTES {
            return Err(WriteError::TooLarge(Code::MDAT));
        }
        let is_full = fragments.is_full() || self.size + size > Fragments::MOST_BYTES;
        Ok(is_full || lane.differs(packet.setup))
    }

    /// Works out the file.
    ///
    /// # Errors
    /// If MP4 can't state an edit or a time for these packets, or `moov` would be over the 256 MiB that a
    /// [`Reader`] takes, or have more edits and other atoms in it than the 65,535 that it lists.
    pub fn finish(self) -> Result<Plan, WriteError> {
        self.finish_with(None)
    }

    /// Prepare a fragmented MP4 for byte-range delivery. The initialization
    /// section follows [RFC 8216 section 3.3](https://www.rfc-editor.org/rfc/rfc8216#section-3.3).
    /// The movie and track headers have zero duration. `mehd` carries the
    /// full duration and the returned ranges take the place of `sidx`.
    ///
    /// The first video track, or the first track without video, sets the
    /// boundaries. A forced fragment break before a dependent picture stays
    /// in the same segment. Packet sync flags come from the caller. They
    /// alone cannot establish independence of all tracks.
    ///
    /// # Errors
    ///
    /// As [`Self::finish`], or if this is not a fragmented file, the main
    /// track has no samples or starts with a dependent picture, a setup
    /// references another file, or no movie clock can count every track
    /// tick and edit exactly.
    pub fn finish_streaming(self) -> Result<(Plan, Segments), WriteError> {
        if self.fragments.is_none() {
            return Err(WriteError::Missing(Code::MVEX));
        }
        if self.lanes.iter().any(Lane::has_external) {
            return Err(WriteError::External);
        }
        let mut segments = Segments {
            initialization: 0..0,
            media: Vec::new(),
        };
        let plan = self.finish_with(Some(&mut segments))?;
        Ok((plan, segments))
    }

    fn finish_with(mut self, delivery: Option<&mut Segments>) -> Result<Plan, WriteError> {
        let streaming = delivery.is_some();
        let ids: Vec<_> = self.lanes.iter().map(Lane::id).collect();
        let mut left_out = Vec::new();
        self.start_fragment();
        for lane in &mut self.lanes {
            lane.settle(&ids, &mut left_out);
        }
        let timelines = self.lanes.iter().map(Lane::timeline);
        let timelines: Vec<_> = timelines.collect::<Result<_, _>>()?;
        let listed = self.lanes.iter().map(Lane::listed);
        let edits = timelines.iter().map(Timeline::count);
        let listed: usize = listed.chain(edits).sum();
        // `mehd` is listed too.
        let announced = usize::from(self.fragments.is_some());
        if listed + announced + self.preface.kept.len() >= Notes::MAX {
            return Err(WriteError::TooMany(Code::ELST));
        }
        let clocks = self.lanes.iter().filter(|_| streaming).map(Lane::clock);
        let clock = Timeline::clock(self.preface.clock, &timelines, clocks)?;
        let tracks = self.lanes.iter().zip(&timelines);
        let durations = tracks.clone();
        let durations = durations.map(|(lane, timeline)| lane.duration(timeline, clock, streaming));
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
        let fragments = self.fragments.take();
        let head = |frames: u64, wide: bool| {
            let mut out = Atoms::default();
            self.preface.write_file_type(&mut out);
            let moov = out.open(Code::MOOV);
            let header_time = |ticks| if streaming { 0 } else { ticks };
            self.preface
                .write_header(&mut out, clock, header_time(longest), last_id);
            for ((lane, timeline), &duration) in tracks.clone().zip(&durations) {
                let times = (clock, header_time(duration));
                lane.write(&mut out, timeline, times, (frames, wide), quicktime);
            }
            if fragments.is_some() {
                Fragments::announce(&mut out, &self.lanes, longest);
            }
            Kept::write_all(&self.preface.kept, &mut out);
            out.close(moov);
            if let Some(fragments) = &fragments {
                if !streaming {
                    fragments.write_index(&mut out, &self.lanes);
                }
            } else {
                out.start_data(self.size, wide);
            }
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
        let mut bytes = head(frames, wide);
        let start = bytes.len();
        let mut pieces = self.pieces;
        if let Some(fragments) = fragments {
            if let Some(delivery) = delivery {
                delivery.initialization = 0..start as u64;
                delivery.media = fragments.ranges(
                    start as u64,
                    &self.lanes,
                    &durations,
                    Span::new(longest, clock),
                )?;
            }
            let (more, fragments) = fragments.into_parts();
            bytes.extend(more);
            pieces = fragments;
        }
        if let Some(first) = pieces.first_mut() {
            first.new += start;
        }
        Ok(Plan {
            bytes,
            pieces,
            left_out,
            gaps: self.gaps,
        })
    }
}
