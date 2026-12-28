//! What a new file says before its blocks: about itself, and of each track.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::ebml::{Field, Id, Notes};
use crate::encode::Elements;
use crate::info::{Header, Info};
use crate::track::{Kind, Track};
use crate::{Reader, WriteError};

/// The kind of file to write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocType {
    /// Matroska, which takes any codec.
    Matroska,

    /// `WebM`: Matroska with only some of its elements, and few codecs. This crate does not check that.
    WebM,
}

impl DocType {
    /// Its name in the EBML header.
    const fn name(self) -> &'static str {
        match self {
            Self::Matroska => "matroska",
            Self::WebM => "webm",
        }
    }
}

/// What a new file says about itself as a whole.
#[derive(Clone, Debug)]
pub struct Preface {
    /// The name of its [`DocType`].
    doc_type: String,

    /// Matroska version it is written to.
    version: u64,

    /// Oldest Matroska version whose readers can play it.
    read_version: u64,

    /// Nanoseconds in one Segment Tick.
    pub(crate) scale: u32,

    /// Children of the EBML header besides the ones above.
    header: Elements,

    /// Children of Info, except for its Duration and `links`.
    info: Elements,

    /// Children of Info that name this file and others that it is played together with.
    links: Elements,

    /// Those of them that name others.
    others: Vec<Id>,
}

impl Preface {
    /// The oldest version that has `SimpleBlock`.
    const OLDEST: u64 = 2;

    /// This crate, as `MuxingApp` names it.
    const LIBRARY: &str = concat!(env!("CARGO_PKG_NAME"), " ", env!("CARGO_PKG_VERSION"));

    /// Nanoseconds in one Segment Tick of a file that starts from nothing, as nearly every file has it.
    const TICK: u32 = 1_000_000;

    /// For a file whose tracks were not in a Matroska file before. Its times are in whole milliseconds.
    /// `program` is the name and version of the program that calls this.
    #[must_use]
    pub fn new(doc_type: DocType, program: &str) -> Self {
        let mut info = Elements::new();
        info.uint(Id::TIMESTAMP_SCALE, Self::TICK.into());
        Self {
            doc_type: doc_type.name().into(),
            version: Header::NEWEST,
            read_version: Self::OLDEST,
            scale: Self::TICK,
            header: Elements::new(),
            info: Self::signed(info, program),
            links: Elements::new(),
            others: Vec::new(),
        }
    }

    /// The same for another kind of file. Matroska takes everything that is in a `WebM` file, but not the other
    /// way around.
    #[must_use]
    pub fn into_type(mut self, doc_type: DocType) -> Self {
        self.doc_type = doc_type.name().into();
        self
    }

    /// `info` with the names of what wrote it.
    fn signed(mut info: Elements, program: &str) -> Elements {
        info.binary(Id::MUXING_APP, Self::LIBRARY.as_bytes());
        info.binary(Id::WRITING_APP, program.as_bytes());
        info
    }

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
        let linked = |id| {
            matches!(
                id,
                Id::SEGMENT_UUID
                    | Id::SEGMENT_FILENAME
                    | Id::PREV_UUID
                    | Id::PREV_FILENAME
                    | Id::NEXT_UUID
                    | Id::NEXT_FILENAME
                    | Id::SEGMENT_FAMILY
                    | Id::CHAPTER_TRANSLATE
            )
        };
        let links = Elements::kept(&info, |id| !linked(id))?;
        let ids = info.children().map(|child| Ok(child?.id()));
        let ids = ids.collect::<Result<Vec<_>, WriteError>>()?.into_iter();
        let others =
            ids.filter(|&id| linked(id) && !matches!(id, Id::SEGMENT_UUID | Id::SEGMENT_FILENAME));
        let others = others.collect();
        let info = Elements::kept(&info, |id| replaced(id) || linked(id))?;
        Ok(Self {
            doc_type: known.doc_type,
            version: known.version.max(Header::NEWEST),
            read_version: known.read_version.max(Self::OLDEST),
            scale,
            header: Elements::kept(&header, written)?,
            info: Self::signed(info, program),
            links,
            others,
        })
    }

    /// The same without the names of this file and those it is played together with: `SegmentUUID`,
    /// `SegmentFilename`, `SegmentFamily`, `ChapterTranslate`, and the previous and next ones.
    ///
    /// For a file with less in it than the source has. Other files may name that one and expect all of its
    /// tracks (RFC 9559 section 17.1).
    #[must_use]
    pub fn unlinked(mut self) -> Self {
        self.links = Elements::new();
        self.others = Vec::new();
        self
    }

    /// What it has that links this file to others, in order: `PrevUUID`, `PrevFilename`, `NextUUID`,
    /// `NextFilename`, `SegmentFamily` and `ChapterTranslate`. That is what [`unlinked`](Self::unlinked) takes
    /// away, besides the names of the file itself.
    #[must_use]
    pub fn links(&self) -> &[Id] {
        &self.others
    }

    /// The contents of Info, to which a Duration can be added.
    pub(crate) fn info(&self) -> Elements {
        let mut info = self.info.clone();
        info.raw(self.links.as_slice());
        info
    }

    /// Writes the EBML header.
    pub(crate) fn header(&self, out: &mut Elements) {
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
    pub(crate) uid: Option<u64>,
    pub(crate) kind: Kind,

    /// How long each frame lasts in nanoseconds, if it says so.
    pub(crate) frame: Option<u64>,

    /// The tracks that it is put together from.
    pub(crate) parts: Vec<u64>,

    /// Its children, except for `TrackNumber`.
    pub(crate) children: Elements,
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
            frame: track.timing.frame,
            parts: Self::read_parts(&entry),
            children: Elements::kept(&entry, |id| id == Id::TRACK_NUMBER)?,
        })
    }

    /// The `TrackUID`s in `TrackOperation`: pictures for each eye, or tracks to be played one after the other.
    /// What is damaged in it is copied as it is and not looked at, for a [`Reader`] does not mind it either.
    fn read_parts(entry: &Field<'_>) -> Vec<u64> {
        let mut parts = Vec::new();
        let mut todo = vec![entry.children()];
        while let Some(children) = todo.pop() {
            for child in children.map_while(Result::ok) {
                match child.id() {
                    Id::TRACK_OPERATION
                    | Id::TRACK_COMBINE_PLANES
                    | Id::TRACK_PLANE
                    | Id::TRACK_JOIN_BLOCKS => todo.push(child.children()),
                    Id::TRACK_PLANE_UID | Id::TRACK_JOIN_UID => parts.extend(child.uint()),
                    _ => {}
                }
            }
        }
        parts
    }

    /// Its `TrackUID`, if it has one.
    #[must_use]
    pub const fn uid(&self) -> Option<u64> {
        self.uid
    }

    /// The `TrackUID`s of others that it is put together from, as its `TrackOperation` says. Without them it can't
    /// be played as it should be.
    #[must_use]
    pub fn parts(&self) -> &[u64] {
        &self.parts
    }

    /// Checks that these can be the tracks of one file.
    pub(crate) fn check(entries: &[Self]) -> Result<(), WriteError> {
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
        if Self::list(entries).len() as u64 > Reader::MAX_HELD {
            return Err(WriteError::TooLarge(Id::TRACKS));
        }
        Ok(())
    }

    /// Writes the Tracks element.
    pub(crate) fn write_all(entries: &[Self], out: &mut Elements) {
        out.binary(Id::TRACKS, Self::list(entries).as_slice());
    }

    /// The contents of the Tracks element, with the tracks numbered from 1.
    fn list(entries: &[Self]) -> Elements {
        let mut tracks = Elements::new();
        for (number, entry) in (1..).zip(entries) {
            let mut children = Elements::new();
            children.uint(Id::TRACK_NUMBER, number);
            children.raw(entry.children.as_slice());
            tracks.binary(Id::TRACK_ENTRY, children.as_slice());
        }
        tracks
    }
}
