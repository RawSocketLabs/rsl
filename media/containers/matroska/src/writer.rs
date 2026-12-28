//! The writer: from elements of files being read to the bytes of a new one.

use alloc::vec;
use alloc::vec::Vec;
use core::mem;

use crate::WriteError;
use crate::block::Block;
use crate::ebml::{Element, Field, Id, Vint};
use crate::encode::Elements;
use crate::layout::{Candidate, Layout};
use crate::listed::Listed;
use crate::moved::Moved;
use crate::pieces::Mix;
use crate::preface::{Entry, Preface};

/// Where the output goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// Somewhere that can be written to again further back. It gets an index and its duration.
    File,

    /// Somewhere that takes bytes in order only. It gets neither.
    Pipe,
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

    layout: Layout,

    /// Finished, but not yet taken.
    out: Elements,

    /// How many bytes came before `out`.
    taken: u64,

    /// Offset of the first byte inside the Segment.
    segment: u64,

    /// Offset of the space kept for the duration.
    duration_at: u64,

    /// The open Cluster, or nothing.
    cluster: Elements,

    listed: Listed,

    /// Space to put a block together in.
    block: Mix,
}

impl Writer {
    /// Bytes the Duration element takes.
    const DURATION: usize = 11;

    /// Starts a file with these tracks. Blocks name them by their place in `entries`, from 0.
    ///
    /// With entries from several files, check that they suit the `preface`: `WebM` allows few
    /// codecs, and a track may need a newer reader than the file it goes into asks for. Entries of
    /// more than 4 MiB together make a valid file, but one that [`Reader`](crate::Reader) refuses.
    ///
    /// # Errors
    /// If there are no tracks or too many, or if two have the same `TrackUID`.
    pub fn new(target: Target, preface: &Preface, entries: &[Entry]) -> Result<Self, WriteError> {
        Entry::check(entries)?;
        let is_file = target == Target::File;
        let mut out = Elements::new();
        let mut listed = Listed::default();
        preface.header(&mut out);
        out.open_head(Id::SEGMENT);
        let segment = out.len();
        if is_file {
            out.void(Listed::LEN);
        }
        listed.add(Id::INFO, (out.len() - segment) as u64);
        let mut info = preface.info();
        if is_file {
            info.void(Self::DURATION);
        }
        out.binary(Id::INFO, info.as_slice());
        let duration_at = (out.len() - Self::DURATION) as u64;
        listed.add(Id::TRACKS, (out.len() - segment) as u64);
        Entry::write_all(entries, &mut out);
        let position = (out.len() - segment) as u64;
        Ok(Self {
            target,
            layout: Layout::new(preface.scale, entries, is_file, position),
            out,
            taken: 0,
            segment: segment as u64,
            duration_at,
            cluster: Elements::new(),
            listed,
            block: Mix::default(),
        })
    }

    /// The bytes that are ready to be appended to the output, if any.
    #[must_use]
    pub fn take(&mut self) -> Vec<u8> {
        self.taken += self.out.len() as u64;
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
        let moved = Moved::new(block, u64::from(track) + 1)?;
        let id = block.element.id;
        let element = Field::only(bytes, id)?.element;
        if element.body.end != block.element.checked_len()? {
            return Err(WriteError::NotThis(id));
        }
        let candidate = Candidate::copied(block, moved.len);
        let place = self.layout.place(track, pts, &candidate)?;
        if let Some(start) = place.starts {
            self.close_cluster(start.closes);
            self.cluster = start.head;
        }
        self.block.clear();
        moved.write(place.time, &mut self.block);
        let at = block.element.at;
        self.block.resolve(bytes, at, &mut self.cluster);
        Ok(())
    }

    /// Gives the Cluster its `size` and lets go of it, if there is one.
    fn close_cluster(&mut self, size: Option<u64>) {
        if let Some(size) = size {
            let mut bytes = mem::take(&mut self.cluster);
            bytes.close(Layout::CLUSTER_SIZE, size);
            if self.out.len() == 0 {
                self.out = bytes;
            } else {
                self.out.raw(bytes.as_slice());
            }
        }
    }

    /// Says how long the file lasts, in nanoseconds, because the source's Info does. Without this it is from the
    /// start of the first frame to the end of the last, or to its start if that is all that is known.
    pub const fn lasts(&mut self, duration: u64) {
        self.layout.lasts(duration);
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
        self.listed.check(id)?;
        // A live stream may change its tags as it goes (RFC 9559 section 23.2).
        let late = self.target == Target::Pipe && self.layout.has_begun();
        if late && id != Id::TAGS {
            return Err(WriteError::Late(id));
        }
        if self.listed.is_full() && !late {
            return Err(WriteError::TooMany(id));
        }
        let len = element.checked_len()?;
        self.layout.check_len(id, len)?;
        let size = self.layout.close();
        self.close_cluster(size);
        if !late {
            self.listed.add(id, self.layout.position());
        }
        self.layout.skip(len);
        let before = self.take();
        self.taken += len;
        Ok(before)
    }

    /// Ends the file.
    pub fn finish(mut self) -> Finished {
        let size = self.layout.close();
        self.close_cluster(size);
        if self.target == Target::Pipe {
            return Finished {
                bytes: self.take(),
                patches: Vec::new(),
            };
        }
        let mut position = self.layout.position();
        let before = self.out.len();
        if let Some(cues) = self.layout.cues(0) {
            self.listed.add(Id::CUES, position);
            self.out.raw(cues.as_slice());
            position += cues.len() as u64;
        }
        if let Some(clusters) = self.layout.clusters(0) {
            self.listed.add(Id::SEEK_HEAD, position);
            self.out.raw(clusters.as_slice());
        }
        let size = self.layout.position() + (self.out.len() - before) as u64;
        let mut patches = vec![
            Patch {
                at: self.segment - Vint::MAX as u64,
                bytes: Elements::size_bytes(size).into(),
            },
            Patch {
                at: self.segment,
                bytes: self.listed.seek_head().into_bytes(),
            },
        ];
        if let Some(duration) = self.layout.duration() {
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
