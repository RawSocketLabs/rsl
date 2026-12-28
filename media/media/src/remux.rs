//! Which blocks of a Matroska file go into a new one, and what else does.

use std::collections::BTreeSet;
use std::fs::File;
use std::ops::Range;
use std::time::Duration;

use media_matroska::{
    Block, DocType, Element, Entry, Event, Gone, Id, Index, Preface, Reader, Step, WriteError,
};

use crate::input::Input;
use crate::note::{Note, Notes};
use crate::output::Output;
use crate::{Caveat, ErrorKind, Matroska, Source};

mod from_mp4;
mod losses;
mod survey;

pub(crate) use from_mp4::FromMp4;

use survey::{Cut, Shown, Survey};

/// Bytes to read at once. Only the start of each block matters, so most of a video file is never read. With
/// less, small blocks take more reads. With much more, the operating system reads all of the file.
const CHUNK: u64 = 4 << 10;

/// Largest Tags to go through for what they say of each track.
const LARGEST_TAGS: u64 = 4 << 20;

/// What to call the tags that a cut makes wrong, such as `NUMBER_OF_FRAMES`.
const STATISTICS: &str = "statistics tags";

/// This crate, as the new file names what made it.
const PROGRAM: &str = concat!(env!("CARGO_PKG_NAME"), " ", env!("CARGO_PKG_VERSION"));

/// A new file made of a Matroska file.
pub(crate) struct Remuxed {
    pub(crate) output: Output,

    /// The tracks that are in it, by their index in the source.
    pub(crate) tracks: Vec<u32>,

    /// What it has of the source, counted from the first block, if that is not all.
    pub(crate) range: Option<Range<Duration>>,

    /// Whether that goes on to the end.
    pub(crate) to_end: bool,

    pub(crate) caveats: Vec<Caveat>,
}

/// Goes through all that a Matroska file holds.
struct Scan<'a> {
    source: Input<'a>,
    reader: Reader,

    /// Whether the rest can't be read.
    is_over: bool,
}

/// A Matroska file as the source of a new one.
pub(crate) struct Remux<'a> {
    scan: Scan<'a>,

    /// The place of each track of the source in the new file, if it is to be in it.
    places: Vec<Option<u32>>,

    /// What Tags should no longer speak of.
    gone: Gone,

    /// What to take, if not all.
    cut: Option<Cut>,

    /// How many blocks of each track of the source went by.
    seen: Vec<usize>,

    index: Index,

    /// How many went by of the tracks that are to be in it.
    blocks: u64,

    /// When the last block of a cut ends, in nanoseconds.
    ends: u64,

    /// How many there were before the last Tags element that is passed on, if there was one.
    before_tags: Option<u64>,

    /// Whether there are blocks between two of them. The later is then for what comes after it (RFC 9559
    /// section 23.2), and in the new file they are all at the start.
    has_tags_between: bool,

    /// Where the source goes on after its proper end.
    trailing: Option<u64>,

    /// Tracks that need others which are not in the new file.
    incomplete: Vec<Caveat>,

    /// How many statistics the cut makes wrong. They are not copied.
    statistics: u64,

    /// What is damaged or not copied.
    notes: Notes,
}

impl<'a> Scan<'a> {
    fn new(source: Input<'a>) -> Self {
        let mut reader = Reader::new();
        reader.set_len(source.len);
        Self {
            source,
            reader,
            is_over: false,
        }
    }

    /// The next thing in it. What the reader can't get past is the last, as damage.
    fn next(&mut self) -> Result<Option<Event>, ErrorKind> {
        if self.is_over {
            return Ok(None);
        }
        loop {
            match self.reader.read(self.source.at, &self.source.bytes) {
                Ok(Step::Need(range)) => self.source.fetch(range)?,
                Ok(Step::Event(event)) => return Ok(Some(event)),
                Ok(Step::Done) => return Ok(None),
                Err(fault) => {
                    self.is_over = true;
                    return Ok(Some(Event::Damaged(fault)));
                }
            }
        }
    }
}

impl<'a> Remux<'a> {
    /// Works out a file with the tracks that have these indices, given a way to open the source. If a `range`
    /// is given, only what is in that. The new file is of the same kind unless another is given.
    pub(crate) fn run(
        source: &Source,
        stored: &Matroska,
        mut tracks: Vec<u32>,
        range: Option<(Duration, Option<Duration>)>,
        kind: Option<DocType>,
        file: File,
    ) -> Result<Remuxed, ErrorKind> {
        let input = |file| Input::new(file, source.size(), CHUNK);
        let cut = match range {
            Some(range) => {
                let mut survey = Survey::new(stored, source.tracks());
                let mut scan = Scan::new(input(file.try_clone()?));
                while let Some(event) = scan.next()? {
                    if let Event::Block(block) = event {
                        survey.add(&block)?;
                    }
                }
                Some(survey.cut(range, &tracks)?)
            }
            None => None,
        };
        let mut caveats = Vec::new();
        let mut range = None;
        let mut to_end = false;
        // A track that can't be read may be missing from those that are known.
        let mut is_whole = tracks.len() == stored.tracks.len() && !source.is_damaged();
        if let Some(cut) = &cut {
            tracks.retain(|&track| cut.takes[track as usize].is_some());
            caveats.clone_from(&cut.caveats);
            range = Some(cut.range.clone());
            to_end = cut.to.is_none();
            is_whole = false;
        }

        let mut remux = Remux::new(stored, &tracks, is_whole, cut, kind, input(file))?;
        while let Some(event) = remux.scan.next()? {
            remux.event(event)?;
        }
        if remux.blocks == 0 {
            return Err(ErrorKind::NoFrames);
        }
        let has_moved_tags = remux.has_moved_tags();
        let notes = remux.notes.finish();
        let is_damaged = notes.iter().any(|note| matches!(note, Note::Damaged(_)));
        if is_damaged || source.is_damaged() {
            caveats.insert(0, Caveat::Damaged);
        } else if let Some(length) = source.length().filter(|_| is_whole) {
            // It may count from zero rather than from the first frame, or know how long the last one is.
            remux.index.lasts(length.span().ticks);
        }
        if remux.ends > 0 {
            // It starts at zero even if nothing does.
            remux.index.lasts(remux.ends);
        }
        caveats.extend(remux.trailing.map(|at| Caveat::Trailing { at }));
        let described = tracks.iter().map(|&track| &stored.tracks[track as usize]);
        let disabled = described.filter(|track| !track.enabled);
        caveats.extend(disabled.map(|track| Caveat::Disabled { track: track.index }));
        caveats.extend(remux.incomplete);
        caveats.extend(has_moved_tags.then_some(Caveat::TagsMoved));
        caveats.extend(notes.into_iter().filter_map(|note| match note {
            Note::NotRead { name, count, .. } => Some(Caveat::NotCopied { name, count }),
            Note::More { count } => Some(Caveat::More { count }),
            _ => None,
        }));
        let statistics = (remux.statistics > 0).then(|| Caveat::NotCopied {
            name: STATISTICS.into(),
            count: remux.statistics,
        });
        caveats.extend(statistics);
        Ok(Remuxed {
            output: remux.index.finish().into(),
            tracks,
            range,
            to_end,
            caveats,
        })
    }

    /// Starts with all that comes before the blocks.
    fn new(
        stored: &Matroska,
        tracks: &[u32],
        is_whole: bool,
        cut: Option<Cut>,
        kind: Option<DocType>,
        mut source: Input<'a>,
    ) -> Result<Self, ErrorKind> {
        let refused = |track| move |reason| ErrorKind::refused(track, reason);
        let header = source.get(stored.header.element.range())?.to_vec();
        let info = source.get(stored.info.element.range())?;
        let mut preface = Preface::copied(&header, info, PROGRAM).map_err(refused(None))?;
        if let Some(kind) = kind {
            preface = preface.into_type(kind);
        }
        let mut notes = Notes::default();
        if !is_whole {
            for id in preface.links() {
                notes.not_read(id.to_string(), stored.info.element.at);
            }
            preface = preface.unlinked();
        }
        let mut places = vec![None; stored.tracks.len()];
        let mut entries = Vec::new();
        for (place, &track) in (0..).zip(tracks) {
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
            time: cut.is_some(),
        };
        let is_incomplete =
            |entry: &Entry| entry.parts().iter().any(|uid| gone.tracks.contains(uid));
        let incomplete = tracks.iter().zip(&entries);
        let incomplete = incomplete.filter(|(_, entry)| is_incomplete(entry));
        let incomplete = incomplete.map(|(&track, _)| Caveat::Incomplete { track });
        Ok(Self {
            incomplete: incomplete.collect(),
            scan: Scan::new(source),
            seen: vec![0; places.len()],
            places,
            gone,
            cut,
            index: Index::new(preface, entries).map_err(refused(None))?,
            blocks: 0,
            ends: 0,
            before_tags: None,
            has_tags_between: false,
            trailing: None,
            statistics: 0,
            notes,
        })
    }

    fn event(&mut self, event: Event) -> Result<(), ErrorKind> {
        match event {
            Event::Block(block) => self.block(block)?,
            Event::Element(element) => self.element(&element)?,
            Event::Damaged(fault) => self.notes.damaged(fault.into()),
            Event::Trailing(at) => self.trailing = Some(at),
            // The others were read when the file was opened.
            _ => {}
        }
        Ok(())
    }

    fn block(&mut self, mut block: Block) -> Result<(), ErrorKind> {
        let track = block.track as usize;
        let place = self.places.get(track);
        // The file had fewer tracks when it was opened.
        let Some(place) = *place.ok_or(ErrorKind::Changed)? else {
            return Ok(());
        };
        let refused = |reason| ErrorKind::refused(Some(block.track), reason);
        // Only a track that scales its own times has blocks without one, and it was refused before.
        let mut pts = block.pts.ok_or_else(|| refused(WriteError::ScaledTrack))?;
        self.blocks += 1;
        if let Some(cut) = &self.cut {
            let at = self.seen[track];
            self.seen[track] += 1;
            let shown = Shown::of(&block);
            let take = cut.takes[track].as_ref();
            let times = take
                .zip(shown)
                .and_then(|(take, shown)| take.times(at, &shown));
            let Some(times) = times else {
                return Ok(());
            };
            // Blocks that refer to this one by its time still do so by the old one. RFC 9559 section 5.1.3.5.5
            // wants that to be right only if possible, and players go by the order instead.
            let since = times.start.checked_sub(cut.from);
            pts = since.ok_or(ErrorKind::TimeRange)?;
            // One that is not stored can't be shortened, and goes on until the next.
            if block.duration.is_some() {
                let is_known = times.end < i64::MAX;
                block.duration = is_known.then(|| times.end.abs_diff(times.start));
            }
            let end = pts
                .unsigned_abs()
                .saturating_add(block.length().unwrap_or(0));
            self.ends = self.ends.max(end);
        }
        self.index.add(place, pts, &block).map_err(refused)
    }

    /// Passes on an element that is not a block, or notes that it is not copied.
    ///
    /// Chapters are for all tracks (RFC 9559 section 5.1.7.1.4), so they hold for some as well. They do not
    /// hold for a part of the time.
    fn element(&mut self, element: &Element) -> Result<(), ErrorKind> {
        let passed = match element.id {
            Id::TAGS if self.gone != Gone::default() => {
                if element.range().end - element.at <= LARGEST_TAGS {
                    let tags = self.scan.source.get(element.range())?;
                    let passed = self.index.pass_tags(tags, &self.gone);
                    self.statistics += passed.as_ref().map_or(0, |passed| passed.statistics);
                    if passed.as_ref().is_ok_and(|passed| !passed.any) {
                        return Ok(());
                    }
                    passed.is_ok()
                } else {
                    false
                }
            }
            Id::CHAPTERS if self.cut.is_some() => false,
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
