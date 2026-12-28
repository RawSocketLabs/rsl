//! Which blocks of a Matroska file go into a new one, and what else does.

use std::collections::BTreeSet;
use std::fs::File;

use media_matroska::{
    Block, Element, Entry, Event, Gone, Id, Index, Preface, Reader, Step, WriteError,
};

use crate::input::Input;
use crate::note::{Note, Notes};
use crate::output::Output;
use crate::{Caveat, ErrorKind, Matroska, Source};

/// Bytes to read at once. Only the start of each block matters, so most of a video file is never read. With
/// less, small blocks take more reads. With much more, the operating system reads all of the file.
const CHUNK: u64 = 4 << 10;

/// Largest Tags to go through for what they say of each track.
const LARGEST_TAGS: u64 = 4 << 20;

/// This crate, as the new file names what made it.
const PROGRAM: &str = concat!(env!("CARGO_PKG_NAME"), " ", env!("CARGO_PKG_VERSION"));

/// A Matroska file as the source of a new one.
pub(crate) struct Remux<'a> {
    source: Input<'a>,

    /// The place of each track of the source in the new file, if it is to be in it.
    places: Vec<Option<u32>>,

    /// The `TrackUID`s of the tracks that are not to be in it.
    gone: Gone,

    index: Index,

    /// How many blocks are in `index`.
    blocks: u64,

    /// How many there were before the last Tags element that is passed on, if there was one.
    before_tags: Option<u64>,

    /// Whether there are blocks between two of them. The later is then for what comes after it (RFC 9559
    /// section 23.2), and in the new file they are all at the start.
    has_tags_between: bool,

    /// Where the source goes on after its proper end.
    trailing: Option<u64>,

    /// What is damaged or not copied.
    notes: Notes,
}

impl<'a> Remux<'a> {
    /// Works out a file with the tracks that have these indices, given the opened source.
    pub(crate) fn run(
        source: &Source,
        stored: &Matroska,
        indices: &[u32],
        file: File,
    ) -> Result<(Output, Vec<Caveat>), ErrorKind> {
        // A track that can't be read may be missing from those that are known.
        let is_whole = indices.len() == stored.tracks.len() && !source.is_damaged();
        let input = Input::new(file, source.size(), CHUNK);
        let (mut remux, incomplete) = Remux::new(stored, indices, is_whole, input)?;
        remux.scan()?;
        if remux.blocks == 0 {
            return Err(ErrorKind::NoFrames);
        }
        let mut caveats = Vec::new();
        let has_moved_tags = remux.has_moved_tags();
        let notes = remux.notes.finish();
        let is_damaged = notes.iter().any(|note| matches!(note, Note::Damaged(_)));
        if is_damaged || source.is_damaged() {
            caveats.push(Caveat::Damaged);
        } else if let Some(length) = source.length().filter(|_| is_whole) {
            // It may count from zero rather than from the first frame, or know how long the last one is.
            remux.index.lasts(length.span().ticks);
        }
        caveats.extend(remux.trailing.map(|at| Caveat::Trailing { at }));
        let tracks = indices.iter().map(|&track| &stored.tracks[track as usize]);
        let disabled = tracks.filter(|track| !track.enabled);
        caveats.extend(disabled.map(|track| Caveat::Disabled { track: track.index }));
        caveats.extend(incomplete);
        caveats.extend(has_moved_tags.then_some(Caveat::TagsMoved));
        caveats.extend(notes.into_iter().filter_map(|note| match note {
            Note::NotRead { name, count, .. } => Some(Caveat::NotCopied { name, count }),
            Note::More { count } => Some(Caveat::More { count }),
            _ => None,
        }));
        Ok((remux.index.finish().into(), caveats))
    }

    /// Starts with all that comes before the blocks. Also gives what is to be said of tracks that need others.
    fn new(
        stored: &Matroska,
        indices: &[u32],
        is_whole: bool,
        mut source: Input<'a>,
    ) -> Result<(Self, Vec<Caveat>), ErrorKind> {
        let refused = |track| move |reason| ErrorKind::refused(track, reason);
        let header = source.get(stored.header.element.range())?.to_vec();
        let info = source.get(stored.info.element.range())?;
        let mut preface = Preface::copied(&header, info, PROGRAM).map_err(refused(None))?;
        let mut notes = Notes::default();
        if !is_whole {
            for id in preface.links() {
                notes.not_read(id.to_string(), stored.info.element.at);
            }
            preface = preface.unlinked();
        }
        let mut places = vec![None; stored.tracks.len()];
        let mut entries = Vec::new();
        for (place, &track) in (0..).zip(indices) {
            let element = &stored.tracks[track as usize].element;
            let entry = Entry::copied(source.get(element.range())?);
            entries.push(entry.map_err(refused(Some(track)))?);
            places[track as usize] = Some(place);
        }
        let uids = |is_kept: bool| {
            let tracks = stored.tracks.iter().zip(&places);
            let tracks = tracks.filter(move |(_, place)| place.is_some() == is_kept);
            tracks.filter_map(|(track, _)| track.uid)
        };
        let kept: BTreeSet<_> = uids(true).collect();
        let gone = Gone {
            tracks: uids(false).filter(|uid| !kept.contains(uid)).collect(),
            time: false,
        };
        let is_incomplete =
            |entry: &Entry| entry.parts().iter().any(|uid| gone.tracks.contains(uid));
        let incomplete = indices.iter().zip(&entries);
        let incomplete = incomplete.filter(|(_, entry)| is_incomplete(entry));
        let incomplete = incomplete.map(|(&track, _)| Caveat::Incomplete { track });
        let incomplete = incomplete.collect();
        let remux = Self {
            source,
            places,
            gone,
            index: Index::new(preface, entries).map_err(refused(None))?,
            blocks: 0,
            before_tags: None,
            has_tags_between: false,
            trailing: None,
            notes,
        };
        Ok((remux, incomplete))
    }

    /// Goes through all of the source.
    fn scan(&mut self) -> Result<(), ErrorKind> {
        let mut reader = Reader::new();
        reader.set_len(self.source.len);
        loop {
            let event = match reader.read(self.source.at, &self.source.bytes) {
                Ok(Step::Need(range)) => {
                    self.source.fetch(range)?;
                    continue;
                }
                Ok(Step::Event(event)) => event,
                Ok(Step::Done) => return Ok(()),
                Err(fault) => {
                    self.notes.damaged(fault.into());
                    return Ok(());
                }
            };
            match event {
                Event::Block(block) => self.block(&block)?,
                Event::Element(element) => self.element(&element)?,
                Event::Damaged(fault) => self.notes.damaged(fault.into()),
                Event::Trailing(at) => self.trailing = Some(at),
                // The others were read when the file was opened.
                _ => {}
            }
        }
    }

    fn block(&mut self, block: &Block) -> Result<(), ErrorKind> {
        let place = self.places.get(block.track as usize);
        // The file had fewer tracks when it was opened.
        let Some(place) = *place.ok_or(ErrorKind::Changed)? else {
            return Ok(());
        };
        let refused = |reason| ErrorKind::refused(Some(block.track), reason);
        // Only a track that scales its own times has blocks without one, and it was refused before.
        let pts = block.pts.ok_or_else(|| refused(WriteError::ScaledTrack))?;
        self.index.add(place, pts, block).map_err(refused)?;
        self.blocks += 1;
        Ok(())
    }

    /// Passes on an element that is not a block, or notes that it is not copied.
    ///
    /// Chapters are for all tracks (RFC 9559 section 5.1.7.1.4), so they hold for some as well.
    fn element(&mut self, element: &Element) -> Result<(), ErrorKind> {
        let passed = match element.id {
            Id::TAGS if self.gone != Gone::default() => {
                if element.range().end - element.at <= LARGEST_TAGS {
                    let tags = self.source.get(element.range())?;
                    let passed = self.index.pass_tags(tags, &self.gone);
                    if passed.as_ref().is_ok_and(|passed| !passed.any) {
                        return Ok(());
                    }
                    passed.is_ok()
                } else {
                    false
                }
            }
            Id::TAGS | Id::CHAPTERS | Id::ATTACHMENTS => self.index.pass(element).is_ok(),
            _ => false,
        };
        if !passed {
            self.notes.element(element);
        } else if element.id == Id::TAGS {
            self.has_tags_between |= self.before_tags.is_some_and(|blocks| blocks < self.blocks);
            self.before_tags = Some(self.blocks);
        }
        Ok(())
    }

    /// Whether some tags of the new file may only hold for a part of the source. Those after the last block
    /// are for all of it, unless there were others before.
    fn has_moved_tags(&self) -> bool {
        let is_after_some = self
            .before_tags
            .is_some_and(|blocks| blocks > 0 && blocks < self.blocks);
        is_after_some || self.has_tags_between
    }
}
