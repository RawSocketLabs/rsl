//! The writer: from elements of files being read to the bytes of a new one.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::mem;

use crate::WriteError;
use crate::block::Block;
use crate::ebml::{Element, Field, Id, Notes, Vint};
use crate::encode::Elements;
use crate::info::{Header, Info};
use crate::reader::Reader;
use crate::track::{Kind, Track};

/// Where the output goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// Somewhere that can be written to again further back. It gets an index and its duration.
    File,

    /// Somewhere that takes bytes in order only. It gets neither.
    Pipe,
}

/// What a new file says about itself as a whole.
#[derive(Clone, Debug)]
pub struct Preface {
    doc_type: String,

    /// Matroska version it is written to.
    version: u64,

    /// Oldest Matroska version whose readers can play it.
    read_version: u64,

    /// Nanoseconds in one Segment Tick.
    scale: u32,

    /// Children of the EBML header besides the ones above.
    header: Elements,

    /// Children of Info, except for its Duration.
    info: Elements,
}

impl Preface {
    /// The oldest version that has `SimpleBlock`.
    const OLDEST: u64 = 2;

    /// This crate, as `MuxingApp` names it.
    const LIBRARY: &str = concat!(env!("CARGO_PKG_NAME"), " ", env!("CARGO_PKG_VERSION"));

    /// The same as another file's, given the bytes of its EBML header and Info elements.
    ///
    /// Everything in them is kept as it is, the `SegmentUUID` and links to other files included,
    /// with these exceptions: checksums and filler are left out, the versions are raised to what
    /// this crate writes, the duration is worked out anew, `MuxingApp` names this crate, and
    /// `WritingApp` is `program`, the name and version of the program that calls this.
    ///
    /// # Errors
    /// If either is not that element, or has a fault that also stops a [`Reader`].
    pub fn copied(header: &[u8], info: &[u8], program: &str) -> Result<Self, WriteError> {
        let header = Field::only(header, Id::EBML)?;
        let info = Field::only(info, Id::INFO)?;
        let known = Header::read(&header, &mut Notes::new())?;
        let scale = Info::read(&info, &mut Notes::new())?.timestamp_scale;
        let written = |id| {
            matches!(
                id,
                Id::EBML_VERSION
                    | Id::EBML_READ_VERSION
                    | Id::EBML_MAX_ID_LENGTH
                    | Id::EBML_MAX_SIZE_LENGTH
                    | Id::DOC_TYPE
                    | Id::DOC_TYPE_VERSION
                    | Id::DOC_TYPE_READ_VERSION
            )
        };
        let replaced = |id| matches!(id, Id::DURATION | Id::MUXING_APP | Id::WRITING_APP);
        let mut info = Elements::kept(&info, replaced)?;
        info.binary(Id::MUXING_APP, Self::LIBRARY.as_bytes());
        info.binary(Id::WRITING_APP, program.as_bytes());
        Ok(Self {
            doc_type: known.doc_type,
            version: known.version.max(Header::NEWEST),
            read_version: known.read_version.max(Self::OLDEST),
            scale,
            header: Elements::kept(&header, written)?,
            info,
        })
    }

    /// Writes the EBML header.
    fn header(&self, out: &mut Elements) {
        let mut header = Elements::new();
        header.uint(Id::EBML_VERSION, 1);
        header.uint(Id::EBML_READ_VERSION, 1);
        header.uint(Id::EBML_MAX_ID_LENGTH, 4);
        header.uint(Id::EBML_MAX_SIZE_LENGTH, 8);
        header.binary(Id::DOC_TYPE, self.doc_type.as_bytes());
        header.uint(Id::DOC_TYPE_VERSION, self.version);
        header.uint(Id::DOC_TYPE_READ_VERSION, self.read_version);
        header.raw(self.header.as_slice());
        out.binary(Id::EBML, header.as_slice());
    }
}

/// A track of a new file.
#[derive(Clone, Debug)]
pub struct Entry {
    uid: Option<u64>,
    kind: Kind,

    /// Its children, except for `TrackNumber`.
    children: Elements,
}

impl Entry {
    /// The same as another file's, given the bytes of its `TrackEntry` element. Everything in it is
    /// kept as it is, except for the number blocks know it by, checksums and filler.
    ///
    /// # Errors
    /// If it is not that element, or has a fault that also stops a [`Reader`] from reporting the
    /// track, or if the track scales its own times.
    pub fn copied(entry: &[u8]) -> Result<Self, WriteError> {
        let entry = Field::only(entry, Id::TRACK_ENTRY)?;
        let track = Track::read(&entry, 0, &mut Notes::new())?;
        if !track.is_timed() {
            return Err(WriteError::ScaledTrack);
        }
        Ok(Self {
            uid: track.uid,
            kind: track.kind,
            children: Elements::kept(&entry, |id| id == Id::TRACK_NUMBER)?,
        })
    }
}

/// Bytes to write over some that were written earlier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    /// Where they go, counting from the first byte of the output.
    pub at: u64,

    /// The bytes.
    pub bytes: Vec<u8>,
}

/// The end of the output.
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use = "the file is not finished until these are written"]
pub struct Finished {
    /// The last bytes to append.
    pub bytes: Vec<u8>,

    /// What to write over afterwards. None for a pipe.
    pub patches: Vec<Patch>,
}

/// Writes one Matroska or `WebM` file, doing no I/O itself.
///
/// Give it blocks and other elements in the order they should be in, append what
/// [`take`](Self::take) returns to the output as often as is convenient, and
/// [`finish`](Self::finish).
///
/// If the program stops before that, what it wrote can still be read: it is then a file without an
/// index that does not say how long it is.
///
/// It holds one Cluster at a time, of five megabytes unless a block is larger, and a small record
/// for each Cluster and index entry.
#[derive(Debug)]
pub struct Writer {
    target: Target,

    /// Nanoseconds in one Segment Tick.
    scale: u32,

    tracks: Vec<Lane>,

    /// Whether any track is video, so that the index needs no audio.
    has_video: bool,

    /// Finished, but not yet taken.
    out: Elements,

    /// How many bytes came before `out`.
    taken: u64,

    /// Offset of the first byte inside the Segment.
    segment: u64,

    /// Offset of the space kept for the duration.
    duration_at: u64,

    cluster: Option<Cluster>,

    /// Whether there has been a Cluster.
    begun: bool,

    /// Segment Position of each Cluster, for a file.
    clusters: Vec<u64>,

    /// What the first `SeekHead` will list.
    listed: Vec<(Id, u64)>,

    cues: Vec<Cue>,

    /// Where the last frame ends, in nanoseconds, or zero.
    end: i128,
}

/// What the writer has to know about a track it is writing.
#[derive(Clone, Debug)]
struct Lane {
    kind: Kind,

    /// Time of its last index entry in Segment Ticks.
    indexed: Option<u64>,
}

/// The Cluster being put together.
#[derive(Debug)]
struct Cluster {
    /// All of it so far, starting with its head.
    bytes: Elements,

    /// Its time in Segment Ticks.
    time: u64,

    /// Segment Position it will have.
    position: u64,

    /// Length of its head and time, where its first block goes.
    front: usize,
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

impl Writer {
    /// Bytes kept for the first `SeekHead`, and for programs that add to the file later.
    const SEEK_HEAD: usize = 1024;

    /// Longest entry in a `SeekHead`.
    const SEEK: usize = 21;

    /// Most entries that fit in the first `SeekHead`, whose head is 6 bytes, leaving 2 for the
    /// smallest filler. The index and the second `SeekHead` need one each.
    const MAX_LISTED: usize = (Self::SEEK_HEAD - 8) / Self::SEEK - 2;

    /// Bytes the Duration element takes.
    const DURATION: usize = 11;

    /// Most contents of a Cluster, in bytes (RFC 9559 section 25.1).
    const MAX_CLUSTER: usize = 5_000_000;

    /// Longest a Cluster lasts, in nanoseconds (RFC 9559 section 25.1).
    const MAX_CLUSTER_TIME: i128 = 5_000_000_000;

    /// A video keyframe starts a new Cluster only after this many nanoseconds, so that video made
    /// of nothing but keyframes does not get one for each.
    const MIN_CLUSTER_TIME: i128 = 1_000_000_000;

    /// Nanoseconds between index entries for an audio track (RFC 9559 section 22.1).
    const AUDIO_CUES: u64 = 500_000_000;

    /// Most bytes that an element passed on may bring the file to. It is half of what the size of a
    /// Segment can say, and the blocks after it never fill the other half.
    const MAX_BEFORE: u64 = 1 << 55;

    /// Starts a file with these tracks. Blocks name them by their place in `entries`, from 0.
    ///
    /// With entries from several files, check that they suit the `preface`: `WebM` allows few
    /// codecs, and a track may need a newer reader than the file it goes into asks for. Entries of
    /// more than 4 MiB together make a valid file, but one that [`Reader`] refuses.
    ///
    /// # Errors
    /// If there are no tracks or too many, or if two have the same `TrackUID`.
    pub fn new(target: Target, preface: &Preface, entries: &[Entry]) -> Result<Self, WriteError> {
        if entries.is_empty() {
            return Err(WriteError::Missing(Id::TRACK_ENTRY));
        }
        if entries.len() > Reader::MAX_TRACKS {
            return Err(WriteError::TooMany(Id::TRACK_ENTRY));
        }
        let mut uids: Vec<_> = entries.iter().filter_map(|entry| entry.uid).collect();
        uids.sort_unstable();
        if uids.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(WriteError::Duplicate(Id::TRACK_UID));
        }
        let lanes = entries.iter().map(|entry| Lane {
            kind: entry.kind,
            indexed: None,
        });
        let mut writer = Self {
            target,
            scale: preface.scale,
            tracks: lanes.collect(),
            has_video: entries.iter().any(|entry| entry.kind == Kind::Video),
            out: Elements::new(),
            taken: 0,
            segment: 0,
            duration_at: 0,
            cluster: None,
            begun: false,
            clusters: Vec::new(),
            listed: Vec::new(),
            cues: Vec::new(),
            end: 0,
        };
        writer.start(preface, entries);
        Ok(writer)
    }

    /// Writes everything that comes before the first Cluster.
    fn start(&mut self, preface: &Preface, entries: &[Entry]) {
        preface.header(&mut self.out);
        self.out.open_head(Id::SEGMENT);
        self.segment = self.at();
        if self.target == Target::File {
            self.out.void(Self::SEEK_HEAD);
        }
        self.list(Id::INFO);
        let mut info = preface.info.clone();
        if self.target == Target::File {
            info.void(Self::DURATION);
        }
        self.out.binary(Id::INFO, info.as_slice());
        self.duration_at = self.at() - Self::DURATION as u64;

        self.list(Id::TRACKS);
        let mut tracks = Elements::new();
        for (number, entry) in (1..).zip(entries) {
            let mut children = Elements::new();
            children.uint(Id::TRACK_NUMBER, number);
            children.raw(entry.children.as_slice());
            tracks.binary(Id::TRACK_ENTRY, children.as_slice());
        }
        self.out.binary(Id::TRACKS, tracks.as_slice());
    }

    /// Offset of the next byte after `out`.
    const fn at(&self) -> u64 {
        self.taken + self.out.len() as u64
    }

    /// Segment Position of the next element after `out`.
    const fn position(&self) -> u64 {
        self.at() - self.segment
    }

    /// Notes that an `id` comes next, for the `SeekHead`.
    fn list(&mut self, id: Id) {
        self.listed.push((id, self.position()));
    }

    /// The bytes that are ready to be appended to the output, if any.
    #[must_use]
    pub fn take(&mut self) -> Vec<u8> {
        self.taken = self.at();
        mem::take(&mut self.out).into_bytes()
    }

    /// Adds a block of another file to track `track` of this one, to be shown at `pts`, in
    /// nanoseconds. `bytes` are those of [`Block::element`].
    ///
    /// The frames, their lacing, flags and duration, and the other elements that came with the block
    /// stay as they are, except for checksums, filler, and a second Block, which the reader has
    /// reported as a fault.
    ///
    /// `pts` need not be the block's own time, but all blocks of a track have to move by the same
    /// amount, because one may refer to another by how far apart they are. It can be below zero,
    /// which readers may take to mean that the block is not shown (RFC 9559 section 11.2).
    ///
    /// # Errors
    /// If the block can't be stored as it is. Nothing is written then, and the writer can go on.
    pub fn copy(
        &mut self,
        track: u32,
        pts: i64,
        block: &Block,
        bytes: &[u8],
    ) -> Result<(), WriteError> {
        let index = track as usize;
        let kind = self
            .tracks
            .get(index)
            .ok_or(WriteError::UnknownTrack(track))?
            .kind;
        // Durations and references inside it are kept, and they count its own track's ticks.
        if block.pts.is_none() {
            return Err(WriteError::ScaledTrack);
        }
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
        if block.other.iter().any(|other| other.id == Id::CODEC_STATE) {
            return Err(WriteError::CodecState);
        }
        let moved = Moved::new(block, bytes, u64::from(track) + 1)?;

        let keyframe = kind == Kind::Video && block.key;
        if !self.has_room(ticks, bytes.len(), keyframe) {
            self.close_cluster();
        }
        let position = self.position();
        let start = || Cluster::new(u64::try_from(ticks).unwrap_or(0), position);
        let cluster = self.cluster.get_or_insert_with(start);
        self.begun = true;
        let inside = cluster.bytes.len();
        let time = cluster.time_of(ticks).ok_or(WriteError::TimeRange)?;
        moved.write(time, &mut cluster.bytes);
        let first = inside == cluster.front;
        let position = cluster.position;
        let inside = (!first).then_some((inside - Cluster::HEAD) as u64);
        self.index(index, ticks, block, position, inside);
        let end = i128::from(pts) + block.length().map_or(0, i128::from);
        self.end = self.end.max(end);
        Ok(())
    }

    /// Whether the open Cluster, if there is one, should take a block of `len` bytes at `ticks`.
    fn has_room(&self, ticks: i64, len: usize, keyframe: bool) -> bool {
        self.cluster.as_ref().is_some_and(|cluster| {
            let time = i128::from(ticks) - i128::from(cluster.time);
            let lasted = time * i128::from(self.scale);
            let limit = if keyframe {
                Self::MIN_CLUSTER_TIME
            } else {
                Self::MAX_CLUSTER_TIME
            };
            let small = cluster.bytes.len() + len <= Self::MAX_CLUSTER;
            small && lasted < limit && cluster.time_of(ticks).is_some()
        })
    }

    fn close_cluster(&mut self) {
        if let Some(cluster) = self.cluster.take() {
            if self.target == Target::File {
                self.clusters.push(cluster.position);
            }
            let bytes = cluster.close();
            if self.out.len() == 0 {
                self.out = bytes;
            } else {
                self.out.raw(bytes.as_slice());
            }
        }
    }

    /// Adds a block to the index if it belongs there (RFC 9559 section 22.1). A block below zero
    /// can't be, because index times have no sign.
    fn index(
        &mut self,
        track: usize,
        ticks: i64,
        block: &Block,
        cluster: u64,
        inside: Option<u64>,
    ) {
        let lane = &mut self.tracks[track];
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
        if wanted && self.target == Target::File {
            lane.indexed = Some(time);
            let duration = block.duration.filter(|_| lane.kind == Kind::Subtitle);
            self.cues.push(Cue {
                time,
                track: track as u64 + 1,
                cluster,
                inside,
                duration: duration.map(|duration| duration / scale),
            });
        }
    }

    /// Says that the file lasts at least until `end`, in nanoseconds. Useful when the last frame of
    /// a track does not store how long it lasts, but the source's Info does.
    pub fn lasts_until(&mut self, end: u64) {
        self.end = self.end.max(end.into());
    }

    /// Makes room for an element of another file: its Tags, Chapters or Attachments, or one this
    /// crate does not know that sits beside them.
    ///
    /// Append what this returns to the output, and then the element's own bytes, all of
    /// [`Element::range`], before anything else. Whether it still fits is the caller's to judge:
    /// Chapters hold times, for one, and Tags name tracks by their `TrackUID`.
    ///
    /// # Errors
    /// If it can't go here. Nothing is written then, and the writer can go on.
    pub fn pass(&mut self, element: &Element) -> Result<Vec<u8>, WriteError> {
        let id = element.id;
        // Everything that sits in a Segment has an ID of four bytes (RFC 9559 section 6.1).
        let on_top = id.get().leading_zeros() < 8;
        let ours = matches!(
            id,
            Id::EBML | Id::SEGMENT | Id::SEEK_HEAD | Id::INFO | Id::TRACKS | Id::CLUSTER | Id::CUES
        );
        if ours || !on_top {
            return Err(WriteError::Misplaced(id));
        }
        let only_one = matches!(id, Id::CHAPTERS | Id::ATTACHMENTS);
        if only_one && self.listed.iter().any(|(listed, _)| *listed == id) {
            return Err(WriteError::Duplicate(id));
        }
        // A live stream may change its tags as it goes (RFC 9559 section 23.2).
        let late = self.target == Target::Pipe && self.begun;
        if late && id != Id::TAGS {
            return Err(WriteError::Late(id));
        }
        if self.listed.len() == Self::MAX_LISTED && !late {
            return Err(WriteError::TooMany(id));
        }
        let too_large = WriteError::TooLarge(id);
        let len = element.body.end.checked_sub(element.at);
        let len = len.ok_or(too_large.clone())?;
        let open = self.cluster.as_ref().map_or(0, |open| open.bytes.len());
        let before = self.at() + open as u64;
        if len > Self::MAX_BEFORE.saturating_sub(before) {
            return Err(too_large);
        }
        self.close_cluster();
        if !late {
            self.list(id);
        }
        let before = self.take();
        self.taken += len;
        Ok(before)
    }

    /// Ends the file.
    pub fn finish(mut self) -> Finished {
        self.close_cluster();
        if self.target == Target::Pipe {
            return Finished {
                bytes: self.take(),
                patches: Vec::new(),
            };
        }
        if !self.cues.is_empty() {
            self.list(Id::CUES);
            let cues = Cue::list(mem::take(&mut self.cues));
            self.out.binary(Id::CUES, cues.as_slice());
        }
        if !self.clusters.is_empty() {
            // Every element has to be listed, and Clusters go in a list of their own (RFC 9559
            // section 6.3).
            self.list(Id::SEEK_HEAD);
            let clusters = self.clusters.iter().map(|&at| (Id::CLUSTER, at));
            let list = Elements::seek_head(clusters);
            self.out.raw(list.as_slice());
        }
        let mut list = Elements::seek_head(self.listed.iter().copied());
        list.void(Self::SEEK_HEAD - list.len());
        let mut patches = vec![
            Patch {
                at: self.segment - Vint::MAX as u64,
                bytes: Elements::size_bytes(self.position()).into(),
            },
            Patch {
                at: self.segment,
                bytes: list.into_bytes(),
            },
        ];
        if self.end > 0 {
            #[expect(clippy::cast_precision_loss, reason = "it is stored as a float")]
            let ticks = self.end as f64 / f64::from(self.scale);
            let mut duration = Elements::new();
            duration.float(Id::DURATION, ticks);
            patches.push(Patch {
                at: self.duration_at,
                bytes: duration.into_bytes(),
            });
        }
        Finished {
            bytes: self.take(),
            patches,
        }
    }
}

impl Cluster {
    /// Length of its ID and size.
    const HEAD: usize = 4 + Vint::MAX;

    fn new(time: u64, position: u64) -> Self {
        let mut bytes = Elements::new();
        bytes.open_head(Id::CLUSTER);
        bytes.uint(Id::TIMESTAMP, time);
        Self {
            time,
            position,
            front: bytes.len(),
            bytes,
        }
    }

    /// How `ticks` is stored in a block here, if it fits.
    fn time_of(&self, ticks: i64) -> Option<i16> {
        i16::try_from(i128::from(ticks) - i128::from(self.time)).ok()
    }

    fn close(mut self) -> Elements {
        let size = self.bytes.len() - Self::HEAD;
        self.bytes.close(Self::HEAD - Vint::MAX, size as u64);
        self.bytes
    }
}

impl Cue {
    /// The contents of the index element.
    fn list(mut cues: Vec<Self>) -> Elements {
        cues.sort_by_key(|cue| (cue.time, cue.track));
        let mut list = Elements::new();
        // One entry can hold a time's positions in several tracks, but only one in each.
        for point in cues.chunk_by(|a, b| a.time == b.time && a.track != b.track) {
            let mut entry = Elements::new();
            entry.uint(Id::CUE_TIME, point[0].time);
            for cue in point {
                entry.binary(Id::CUE_TRACK_POSITIONS, cue.position().as_slice());
            }
            list.binary(Id::CUE_POINT, entry.as_slice());
        }
        list
    }

    fn position(&self) -> Elements {
        let mut position = Elements::new();
        position.uint(Id::CUE_TRACK, self.track);
        position.uint(Id::CUE_CLUSTER_POSITION, self.cluster);
        if let Some(inside) = self.inside {
            position.uint(Id::CUE_RELATIVE_POSITION, inside);
        }
        if let Some(duration) = self.duration {
            position.uint(Id::CUE_DURATION, duration);
        }
        position
    }
}

/// A block of another file on its way to this one.
struct Moved<'a> {
    /// The new track number.
    number: Vint,

    /// The block's contents after its track number and time.
    rest: &'a [u8],

    /// What comes before and after the block, if it is in a `BlockGroup`.
    group: Option<(Elements, Elements)>,
}

impl<'a> Moved<'a> {
    /// `bytes` are those of the element that holds `block`.
    fn new(block: &Block, bytes: &'a [u8], number: u64) -> Result<Self, WriteError> {
        let id = block.element.id;
        let not_this = WriteError::NotThis(id);
        let holder = Field::only(bytes, id)?;
        if holder.element.range().end != block.element.range().end - block.element.at {
            return Err(not_this);
        }
        let mut contents = None;
        let mut group = None;
        if id == Id::SIMPLE_BLOCK {
            contents = Some(holder.bytes);
        } else {
            // The reader may have passed over a damaged block to reach this one.
            let frames = block.frames.range.start - block.element.at;
            let (mut before, mut after) = (Elements::new(), Elements::new());
            for child in holder.children() {
                let child = child?;
                match child.id() {
                    Id::BLOCK if child.element.body.contains(&(frames - 1)) => {
                        contents = Some(child.bytes);
                    }
                    Id::BLOCK | Id::CRC_32 | Id::VOID => {}
                    _ if contents.is_none() => before.raw(holder.stored(&child)),
                    _ => after.raw(holder.stored(&child)),
                }
            }
            group = Some((before, after));
        }
        let contents = contents.ok_or(not_this.clone())?;
        let old = Vint::read(contents, Vint::MAX).map_err(|_| not_this.clone())?;
        Ok(Self {
            number: Vint::shortest(number),
            rest: contents.get(old.width + 2..).ok_or(not_this)?,
            group,
        })
    }

    /// Writes it with `time` as its place in the Cluster.
    fn write(&self, time: i16, out: &mut Elements) {
        let len = self.number.width + 2 + self.rest.len();
        let id = if let Some((before, after)) = &self.group {
            let block = Elements::len_of(Id::BLOCK, len);
            out.head(Id::BLOCK_GROUP, before.len() + block + after.len());
            out.raw(before.as_slice());
            Id::BLOCK
        } else {
            Id::SIMPLE_BLOCK
        };
        out.head(id, len);
        out.vint(self.number);
        out.raw(&time.to_be_bytes());
        out.raw(self.rest);
        if let Some((_, after)) = &self.group {
            out.raw(after.as_slice());
        }
    }
}
