//! A new file worked out before any of it is written.

use alloc::vec::Vec;

use media_types::{Discard, Packet};

use crate::WriteError;
use crate::block::Block;
use crate::ebml::{Element, Field, Id, Vint};
use crate::encode::Elements;
use crate::gone::{Gone, PassedTags};
use crate::layout::{Candidate, Layout};
use crate::listed::Listed;
use crate::moved::Moved;
use crate::pieces::{Mix, Piece};
use crate::preface::{Entry, Preface};

/// Works out a new file from the blocks of another that are to be in it.
///
/// Tell it every block first, in the order that they are to have in the new file. Then
/// [`finish`](Self::finish) gives all bytes that are new, and says which ones of the source go between them.
/// The index comes before the blocks, and nothing written has to be changed later, so the file can go to a
/// pipe, and players can seek in it while it is still arriving.
///
/// A [`Writer`](crate::Writer) needs no more than one block at a time, and can start writing before the last
/// one is known.
///
/// For each block it holds about 40 bytes, or 100 if the block is in the index. It takes no more once it holds
/// a gigabyte.
#[derive(Debug)]
pub struct Index {
    preface: Preface,

    entries: Vec<Entry>,

    /// Segment Positions in it count from the first Cluster.
    layout: Layout,

    /// All Clusters. The size of the last one is still open.
    clusters: Mix,

    /// Where that size goes in the new bytes of `clusters`.
    open_at: usize,

    /// What goes at the front besides the index. The positions are not known yet.
    listed: Listed,

    /// Elements passed on.
    passed: Vec<(Id, Mix)>,

    /// Most memory to take.
    limit: usize,
}

/// A new file, ready to be written.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Plan {
    /// Everything in the file that does not come from the source, one after the other.
    pub bytes: Vec<u8>,

    /// The file in order: each has the next few of the new bytes and then some of the source. Together they use
    /// up `bytes`.
    pub pieces: Vec<Piece>,
}

impl Index {
    /// Most memory that new bytes, pieces and index entries may take.
    const LIMIT: usize = 1 << 30;

    /// Starts a file with these tracks. Blocks name them by their place in `entries`, from 0.
    ///
    /// All blocks and elements added have to be from one file, because a [`Piece`] does not say which it is
    /// from.
    ///
    /// # Errors
    /// If there are no tracks or too many, or if two have the same `TrackUID`.
    pub fn new(preface: Preface, entries: Vec<Entry>) -> Result<Self, WriteError> {
        Entry::check(&entries)?;
        let mut listed = Listed::default();
        listed.add(Id::INFO, 0);
        listed.add(Id::TRACKS, 0);
        Ok(Self {
            layout: Layout::new(preface.scale, &entries, true, 0),
            preface,
            entries,
            clusters: Mix::default(),
            open_at: 0,
            listed,
            passed: Vec::new(),
            limit: Self::LIMIT,
        })
    }

    /// Adds a block to track `track`, to be shown at `pts`, in nanoseconds. What is kept of it and what `pts`
    /// may be is as for [`Writer::copy`](crate::Writer::copy). `block` has to be as the reader gave it.
    ///
    /// # Errors
    /// If the block can't be stored as it is, or there is no room for more. Nothing has changed then.
    pub fn add(&mut self, track: u32, pts: i64, block: &Block) -> Result<(), WriteError> {
        let moved = Moved::new(block, u64::from(track) + 1)?;
        let candidate = Candidate::copied(block, moved.len);
        self.put(track, pts, &moved, &candidate)
    }

    /// Adds a frame that was not in a Matroska file before. All of its times are in nanoseconds. When it is
    /// shown and how long it lasts have to be in whole ticks.
    ///
    /// [`Packet::track`] is the place of its track in this file. Its decode time is not stored: packets of a
    /// track have to come in decode order, which is all that Matroska has. A duration takes more room than
    /// none, and is only needed where the next frame does not start when this one ends, or for subtitles. A
    /// frame with something to discard has to have one if the track says how long its frames last, so without
    /// one it gets that.
    ///
    /// Give packets of all tracks sorted by time, as near as decode order lets them. Players read them in this
    /// order.
    ///
    /// # Errors
    /// If a block can't store it, or there is no room for more. Nothing has changed then.
    /// [`WriteError::BetweenTicks`] can also mean that the duration it would get is not in whole ticks.
    pub fn add_packet(&mut self, packet: &Packet) -> Result<(), WriteError> {
        let track = packet.track;
        let entry = self.entries.get(track as usize);
        let frame = entry.ok_or(WriteError::UnknownTrack(track))?.frame;
        let pts = packet.pts.ok_or(WriteError::Untimed)?;
        let scale = self.preface.scale;
        // RFC 9559 section 5.1.3.5.3: a BlockGroup has one if the track has a DefaultDuration.
        let is_whole = packet.discard == Discard::default();
        let duration = packet.duration.or(frame.filter(|_| !is_whole));
        let moved = Moved::made(packet, duration, u64::from(track) + 1, scale)?;
        let candidate = Candidate {
            id: moved.id(),
            len: moved.len,
            key: packet.key,
            duration,
            length: duration.or(frame),
            scale,
        };
        self.put(track, pts, &moved, &candidate)
    }

    fn put(
        &mut self,
        track: u32,
        pts: i64,
        moved: &Moved,
        candidate: &Candidate,
    ) -> Result<(), WriteError> {
        if self.held() > self.limit {
            return Err(WriteError::TooMany(Id::BLOCK));
        }
        let place = self.layout.place(track, pts, candidate)?;
        if let Some(start) = place.starts {
            self.close_cluster(start.closes);
            self.open_at = self.clusters.new.len() + Layout::CLUSTER_SIZE;
            self.clusters.new.raw(start.head.as_slice());
        }
        moved.write(place.time, &mut self.clusters);
        Ok(())
    }

    /// Memory taken, apart from what `new` was given.
    fn held(&self) -> usize {
        let passed = self.passed.iter().map(|(_, passed)| passed.held());
        self.clusters.held() + self.layout.held() + passed.sum::<usize>()
    }

    fn close_cluster(&mut self, size: Option<u64>) {
        if let Some(size) = size {
            self.clusters.new.close(self.open_at, size);
        }
    }

    /// Says how long the file lasts, in nanoseconds, because the source's Info does. Without this it is from the
    /// start of the first frame to the end of the last, or to its start if that is all that is known.
    pub const fn lasts(&mut self, duration: u64) {
        self.layout.lasts(duration);
    }

    /// Adds an element of the source as it is: its Tags, Chapters or Attachments, or one this crate does not
    /// know that sits beside them. It goes before the blocks, no matter when it is added.
    ///
    /// Whether it still fits is the caller's to judge: Chapters hold times, for one, and Tags name tracks by
    /// their `TrackUID`, for which there is [`pass_tags`](Self::pass_tags).
    ///
    /// # Errors
    /// If it can't go here. Nothing has changed then.
    pub fn pass(&mut self, element: &Element) -> Result<(), WriteError> {
        let id = element.id;
        self.check_pass(id)?;
        element.checked_len()?;
        let mut passed = Mix::default();
        passed.source(&element.range());
        self.keep(id, passed)
    }

    /// Adds what a Tags element says of anything that is not `gone`, given its bytes.
    ///
    /// A Tag that names no tracks but such is left out, even if it is about an attachment as well. The names of
    /// such tracks are taken out of the others. If nothing is left, there is no Tags element.
    ///
    /// # Errors
    /// If it is not that element, or damaged in a way that hides what a Tag is about, or there is no room for
    /// another. Nothing has changed then.
    pub fn pass_tags(&mut self, tags: &[u8], gone: &Gone) -> Result<PassedTags, WriteError> {
        let (kept, statistics) = gone.tags(&Field::only(tags, Id::TAGS)?)?;
        let any = kept.len() > 0;
        if any {
            self.check_pass(Id::TAGS)?;
            let mut passed = Mix::default();
            passed.new.binary(Id::TAGS, kept.as_slice());
            self.keep(Id::TAGS, passed)?;
        }
        Ok(PassedTags { any, statistics })
    }

    fn check_pass(&self, id: Id) -> Result<(), WriteError> {
        self.listed.check(id)?;
        if self.listed.is_full() {
            return Err(WriteError::TooMany(id));
        }
        Ok(())
    }

    fn keep(&mut self, id: Id, passed: Mix) -> Result<(), WriteError> {
        self.layout.check_len(id, passed.len())?;
        self.layout.reserve(passed.len());
        self.listed.add(id, 0);
        self.passed.push((id, passed));
        Ok(())
    }

    /// Works out the file.
    #[must_use]
    pub fn finish(mut self) -> Plan {
        let size = self.layout.close();
        self.close_cluster(size);

        // The order that RFC 9559 section 25.3.3 recommends.
        self.passed.sort_by_key(|(id, _)| match *id {
            Id::CHAPTERS => 0,
            Id::ATTACHMENTS => 1,
            Id::TAGS => 2,
            _ => 3,
        });
        let mut listed = Listed::default();
        let mut front = Mix::default();
        let position = |front: &Mix| Listed::LEN as u64 + front.len();
        listed.add(Id::INFO, position(&front));
        let mut info = self.preface.info();
        if let Some(duration) = self.layout.duration() {
            info.raw(duration.as_slice());
        }
        front.new.binary(Id::INFO, info.as_slice());
        listed.add(Id::TRACKS, position(&front));
        Entry::write_all(&self.entries, &mut front.new);
        for (id, passed) in &self.passed {
            listed.add(*id, position(&front));
            front.append(passed);
        }

        // The index says how far on the Clusters are, which depends on how long it is itself. That only grows
        // with the distance, so this comes to an end.
        let before = position(&front);
        let mut cues = self.layout.cues(before);
        let base = loop {
            let base = before + cues.as_ref().map_or(0, Elements::len) as u64;
            let again = self.layout.cues(base);
            let same = again.as_ref().map(Elements::len) == cues.as_ref().map(Elements::len);
            cues = again;
            if same {
                break base;
            }
        };
        if let Some(cues) = cues {
            listed.add(Id::CUES, before);
            front.new.raw(cues.as_slice());
        }
        let end = base + self.clusters.len();
        let clusters = self.layout.clusters(base);
        if clusters.is_some() {
            listed.add(Id::SEEK_HEAD, end);
        }

        let mut file = Mix::default();
        self.preface.header(&mut file.new);
        file.new.open_head(Id::SEGMENT);
        let segment = file.new.len();
        file.new.raw(listed.seek_head().as_slice());
        file.append(&front);
        file.append(&self.clusters);
        if let Some(clusters) = clusters {
            file.new.raw(clusters.as_slice());
        }
        let size = file.len() - segment as u64;
        file.new.close(segment - Vint::MAX, size);
        let (bytes, pieces) = file.into_parts();
        Plan { bytes, pieces }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::{Event, Reader, Step};

    /// A hostile file can have a block in every nine bytes, and each takes more than that here.
    #[test]
    fn it_takes_only_so_much_memory() {
        let mut file = b"\x1A\x45\xDF\xA3\x87\x42\x82\x84webm\x18\x53\x80\x67\xFF".to_vec();
        let info = file.len()..file.len() + 5;
        file.extend(b"\x15\x49\xA9\x66\x80\x16\x54\xAE\x6B\x8C");
        let entry = file.len()..file.len() + 12;
        file.extend(b"\xAE\x8A\xD7\x81\x01\x83\x81\x02\x86\x82A1");
        file.extend(b"\x1F\x43\xB6\x75\xFF\xE7\x81\x00\xA3\x85\x81\x00\x00\x80h");
        let mut reader = Reader::new();
        reader.set_len(file.len() as u64);
        let block = loop {
            match reader.read(0, &file).expect("it is a valid file") {
                Step::Event(Event::Block(block)) => break block,
                Step::Event(_) => {}
                step => panic!("{step:?} before a block"),
            }
        };
        let preface = Preface::copied(&file[..12], &file[info], "test").expect("they are valid");
        let entry = Entry::copied(&file[entry]).expect("it is valid");
        let mut index = Index::new(preface, vec![entry]).expect("one track");
        index.limit = 1000;
        let added = (0..1000).take_while(|_| index.add(0, 0, &block).is_ok());
        let added = added.count();
        assert!((10..40).contains(&added), "{added}");
        let refused = index.add(0, 0, &block);
        assert_eq!(refused, Err(WriteError::TooMany(Id::BLOCK)));
        assert_eq!(index.finish().pieces.len(), added + 1);
    }
}
