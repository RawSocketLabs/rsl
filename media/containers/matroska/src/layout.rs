//! Where blocks go in a new file, and what its index says of them.

use alloc::vec::Vec;
use core::mem;
use core::ops::Range;

use crate::WriteError;
use crate::block::Block;
use crate::ebml::{Id, Vint};
use crate::encode::Elements;
use crate::preface::Entry;
use crate::track::Kind;

/// Decides which Cluster each block goes in and which ones the index lists. It knows sizes and times, and
/// writes nothing.
#[derive(Debug)]
pub(crate) struct Layout {
    /// Nanoseconds in one Segment Tick.
    scale: u32,

    tracks: Vec<Lane>,

    /// Whether any track is video, so that the index needs no audio.
    has_video: bool,

    /// Whether to remember what an index needs.
    is_indexed: bool,

    /// Segment Position of whatever comes next.
    position: u64,

    /// Bytes that something else will take, somewhere before.
    reserved: u64,

    /// The Cluster that takes more blocks.
    open: Option<Cluster>,

    has_begun: bool,

    /// Segment Position of each Cluster, for the index.
    clusters: Vec<u64>,

    cues: Vec<Cue>,

    /// When the first frame starts and the last one ends, in nanoseconds.
    span: Option<Range<i128>>,

    /// How long the file lasts, in nanoseconds, if that is known better than from its frames.
    lasts: Option<u64>,
}

/// What has to be known about a track to index it.
#[derive(Clone, Debug)]
struct Lane {
    kind: Kind,

    /// Time of its last index entry in Segment Ticks.
    indexed: Option<u64>,
}

/// A Cluster that is not finished.
#[derive(Clone, Copy, Debug)]
struct Cluster {
    /// Its time in Segment Ticks.
    time: u64,

    /// Its Segment Position.
    position: u64,

    /// Its length so far.
    len: u64,

    /// Length of its head and time, where its first block goes.
    front: u64,
}

/// What decides where a block goes, besides its time.
pub(crate) struct Candidate {
    /// The element that will hold it.
    pub(crate) id: Id,

    /// Length of that element.
    pub(crate) len: u64,

    /// Whether decoding can start here.
    pub(crate) key: bool,

    /// The duration stored with it, in nanoseconds.
    pub(crate) duration: Option<u64>,

    /// How long its frames last together in nanoseconds, if that is known.
    pub(crate) length: Option<u64>,

    /// Nanoseconds in one tick of the file it is from.
    pub(crate) scale: u32,
}

impl Candidate {
    /// A block of another file that will take `len` bytes.
    pub(crate) fn copied(block: &Block, len: u64) -> Self {
        Self {
            id: block.element.id,
            len,
            key: block.key,
            duration: block.duration,
            length: block.length(),
            scale: block.scale,
        }
    }
}

/// Where a block goes.
#[derive(Debug)]
pub(crate) struct Place {
    /// The Cluster that has to start first, if the open one does not take the block.
    pub(crate) starts: Option<Start>,

    /// Its time as the block has to store it.
    pub(crate) time: i16,
}

/// The start of a new Cluster.
#[derive(Debug)]
pub(crate) struct Start {
    /// The size to put in the one before, if that was still open.
    pub(crate) closes: Option<u64>,

    /// Its first bytes. Its size is left open, [`Layout::CLUSTER_SIZE`] bytes in.
    pub(crate) head: Elements,
}

/// An index entry. Times are in Segment Ticks.
#[derive(Debug)]
struct Cue {
    time: u64,
    track: u64,

    /// Segment Position of the Cluster.
    cluster: u64,

    /// Where the block is inside the Cluster, unless it is the first there.
    inside: Option<u64>,

    /// Given for subtitles.
    duration: Option<u64>,
}

impl Layout {
    /// Where the size of a Cluster is stored inside it.
    pub(crate) const CLUSTER_SIZE: usize = 4;

    /// Length of a Cluster's ID and size.
    const CLUSTER_HEAD: usize = Self::CLUSTER_SIZE + Vint::MAX;

    /// Most bytes in a Cluster, unless one block has more (RFC 9559 section 25.1).
    const MAX_CLUSTER: u64 = 5_000_000;

    /// Longest a Cluster lasts, in nanoseconds (RFC 9559 section 25.1).
    const MAX_CLUSTER_TIME: i128 = 5_000_000_000;

    /// A video keyframe starts a new Cluster only after this many nanoseconds, so that video made
    /// of nothing but keyframes does not get one for each.
    const MIN_CLUSTER_TIME: i128 = 1_000_000_000;

    /// Nanoseconds between index entries for an audio track (RFC 9559 section 22.1).
    const AUDIO_CUES: u64 = 500_000_000;

    /// Most bytes that anything may bring a file to. It is half of what the size of a Segment can say, and
    /// what comes at the end never fills the other half.
    pub(crate) const MAX_FILE: u64 = 1 << 55;

    pub(crate) fn new(scale: u32, entries: &[Entry], is_indexed: bool, position: u64) -> Self {
        let lanes = entries.iter().map(|entry| Lane {
            kind: entry.kind,
            indexed: None,
        });
        Self {
            scale,
            tracks: lanes.collect(),
            has_video: entries.iter().any(|entry| entry.kind == Kind::Video),
            is_indexed,
            position,
            reserved: 0,
            open: None,
            has_begun: false,
            clusters: Vec::new(),
            cues: Vec::new(),
            span: None,
            lasts: None,
        }
    }

    /// Segment Position of whatever comes next.
    pub(crate) const fn position(&self) -> u64 {
        self.position
    }

    /// Whether there has been a Cluster.
    pub(crate) const fn has_begun(&self) -> bool {
        self.has_begun
    }

    /// Leaves room for something else of `len` bytes. An open Cluster has to be closed first.
    pub(crate) const fn skip(&mut self, len: u64) {
        self.position += len;
    }

    /// Counts `len` bytes towards the length of the file, which positions don't take account of.
    pub(crate) const fn reserve(&mut self, len: u64) {
        self.reserved += len;
    }

    /// About how much memory it takes.
    pub(crate) const fn held(&self) -> usize {
        self.cues.len() * mem::size_of::<Cue>() + self.clusters.len() * mem::size_of::<u64>()
    }

    /// Lets the open Cluster take no more blocks. Returns the size to put in it, if there was one.
    pub(crate) fn close(&mut self) -> Option<u64> {
        let closed = self.open.take()?;
        Some(closed.len - Self::CLUSTER_HEAD as u64)
    }

    /// Checks that an element of `len` bytes can come next.
    pub(crate) fn check_len(&self, id: Id, len: u64) -> Result<(), WriteError> {
        if len > Self::MAX_FILE.saturating_sub(self.position + self.reserved) {
            return Err(WriteError::TooLarge(id));
        }
        Ok(())
    }

    /// Finds the place for a block to be shown at `pts`, in nanoseconds. If it fails, nothing has changed.
    pub(crate) fn place(
        &mut self,
        track: u32,
        pts: i64,
        block: &Candidate,
    ) -> Result<Place, WriteError> {
        let len = block.len;
        let lane = self.tracks.get(track as usize);
        let kind = lane.ok_or(WriteError::UnknownTrack(track))?.kind;
        if block.scale != self.scale {
            return Err(WriteError::OtherTicks);
        }
        let scale = i64::from(self.scale);
        if pts % scale != 0 {
            return Err(WriteError::BetweenTicks);
        }
        let ticks = pts / scale;
        if ticks < i64::from(i16::MIN) {
            return Err(WriteError::TimeRange);
        }
        self.check_len(block.id, len)?;

        let keyframe = kind == Kind::Video && block.key;
        let open = self.open;
        let open = open.filter(|open| self.has_room(open, ticks, len, keyframe));
        let (mut cluster, starts) = if let Some(open) = open {
            (open, None)
        } else {
            // A Cluster's time has no sign.
            let time = u64::try_from(ticks).unwrap_or(0);
            let mut head = Elements::new();
            head.open_head(Id::CLUSTER);
            head.uint(Id::TIMESTAMP, time);
            let front = head.len() as u64;
            let cluster = Cluster {
                time,
                position: self.position,
                len: front,
                front,
            };
            (cluster, Some(head))
        };
        let time = cluster.time_of(ticks).ok_or(WriteError::TimeRange)?;
        let starts = starts.map(|head| Start {
            closes: self.close(),
            head,
        });
        if starts.is_some() && self.is_indexed {
            self.clusters.push(cluster.position);
        }
        self.has_begun = true;
        self.index(track, ticks, block, &cluster);
        cluster.len += len;
        self.position = cluster.position + cluster.len;
        self.open = Some(cluster);
        let start = i128::from(pts);
        let end = start + block.length.map_or(0, i128::from);
        let span = self.span.get_or_insert(start..end);
        span.start = span.start.min(start);
        span.end = span.end.max(end);
        Ok(Place { starts, time })
    }

    /// Whether `cluster` should take a block of `len` bytes at `ticks`.
    fn has_room(&self, cluster: &Cluster, ticks: i64, len: u64, keyframe: bool) -> bool {
        let time = i128::from(ticks) - i128::from(cluster.time);
        let lasted = time * i128::from(self.scale);
        let limit = if keyframe {
            Self::MIN_CLUSTER_TIME
        } else {
            Self::MAX_CLUSTER_TIME
        };
        let small = cluster.len + len <= Self::MAX_CLUSTER;
        small && lasted < limit && cluster.time_of(ticks).is_some()
    }

    /// Adds a block that comes next in `cluster` to the index if it belongs there (RFC 9559 section 22.1). A
    /// block below zero can't be, because index times have no sign.
    fn index(&mut self, track: u32, ticks: i64, block: &Candidate, cluster: &Cluster) {
        let lane = &mut self.tracks[track as usize];
        let Ok(time) = u64::try_from(ticks) else {
            return;
        };
        let scale = u64::from(self.scale);
        let wanted = match lane.kind {
            Kind::Video => block.key,
            Kind::Subtitle => true,
            Kind::Audio if self.has_video => false,
            Kind::Audio => lane.indexed.is_none_or(|last| {
                time.saturating_sub(last).saturating_mul(scale) >= Self::AUDIO_CUES
            }),
            _ => false,
        };
        if wanted && self.is_indexed {
            lane.indexed = Some(time);
            let duration = block.duration.filter(|_| lane.kind == Kind::Subtitle);
            let first = cluster.len == cluster.front;
            self.cues.push(Cue {
                time,
                track: u64::from(track) + 1,
                cluster: cluster.position,
                inside: (!first).then(|| cluster.len - Self::CLUSTER_HEAD as u64),
                duration: duration.map(|duration| duration / scale),
            });
        }
    }

    /// Says how long the file lasts, in nanoseconds.
    pub(crate) const fn lasts(&mut self, duration: u64) {
        self.lasts = Some(duration);
    }

    /// The index element, if anything is in it, for a file whose Segment Positions are all `base` higher
    /// than was thought.
    pub(crate) fn cues(&mut self, base: u64) -> Option<Elements> {
        self.cues.sort_by_key(|cue| (cue.time, cue.track));
        (!self.cues.is_empty()).then(|| {
            let mut cues = Elements::new();
            cues.binary(Id::CUES, Cue::list(&self.cues, base).as_slice());
            cues
        })
    }

    /// The second `SeekHead`, if there are any Clusters. Every element has to be listed, and Clusters go in a
    /// list of their own (RFC 9559 section 6.3).
    pub(crate) fn clusters(&self, base: u64) -> Option<Elements> {
        let clusters = self.clusters.iter();
        let clusters = clusters.map(|&position| (Id::CLUSTER, base + position));
        (!self.clusters.is_empty()).then(|| Elements::seek_head(clusters))
    }

    /// The Duration element, unless that is zero.
    pub(crate) fn duration(&self) -> Option<Elements> {
        let played = self.span.as_ref().map(|span| span.end - span.start);
        let lasts = self.lasts.map(i128::from).or(played)?;
        (lasts > 0).then(|| {
            #[expect(clippy::cast_precision_loss, reason = "it is stored as a float")]
            let ticks = lasts as f64 / f64::from(self.scale);
            let mut duration = Elements::new();
            duration.float(Id::DURATION, ticks);
            duration
        })
    }
}

impl Cluster {
    /// How `ticks` is stored in a block here, if it fits.
    fn time_of(&self, ticks: i64) -> Option<i16> {
        i16::try_from(i128::from(ticks) - i128::from(self.time)).ok()
    }
}

impl Cue {
    /// The contents of the index element, given sorted entries and the Segment Position that theirs count from.
    fn list(cues: &[Self], base: u64) -> Elements {
        let mut list = Elements::new();
        // One entry can hold a time's positions in several tracks, but only one in each.
        for point in cues.chunk_by(|a, b| a.time == b.time && a.track != b.track) {
            let mut entry = Elements::new();
            entry.uint(Id::CUE_TIME, point[0].time);
            for cue in point {
                entry.binary(Id::CUE_TRACK_POSITIONS, cue.position(base).as_slice());
            }
            list.binary(Id::CUE_POINT, entry.as_slice());
        }
        list
    }

    fn position(&self, base: u64) -> Elements {
        let mut position = Elements::new();
        position.uint(Id::CUE_TRACK, self.track);
        position.uint(Id::CUE_CLUSTER_POSITION, base + self.cluster);
        if let Some(inside) = self.inside {
            position.uint(Id::CUE_RELATIVE_POSITION, inside);
        }
        if let Some(duration) = self.duration {
            position.uint(Id::CUE_DURATION, duration);
        }
        position
    }
}
