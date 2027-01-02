//! Which blocks of a Matroska file go into a new one, and what else does.

use std::collections::BTreeSet;
use std::ops::Range;
use std::time::Duration;

use media_matroska::{Block, DocType, Element, Entry, Event, Gone, Id, Index, Preface, WriteError};
use media_types::Packing;
use media_vp9::Image;

use crate::hevc::Headers;
use crate::input::Input;
use crate::note::{Note, Notes};
use crate::origin::Reading;
use crate::output::Output;
use crate::scan::Scan;
use crate::{Caveat, ErrorKind, Hidden, Matroska, Source};

mod aac;
mod from_mp4;
mod losses;
mod transport;

pub use aac::AacStream;
pub(crate) use aac::AacTrack;
pub(crate) use from_mp4::FromMp4;
pub use transport::AvcStream;

use crate::survey::{Cut, Shown, Survey};

/// Movie-level metadata omitted when encoding a new MP4 header.
pub(crate) fn movie_losses(stored: &crate::Mp4, moov: &[u8]) -> impl Iterator<Item = Caveat> {
    let mut losses = losses::Losses::new(stored, moov);
    losses.movie(stored, false);
    losses.notes.finish().into_iter().filter_map(Note::lost)
}

/// Largest Tags to go through for what they say of each track.
const LARGEST_TAGS: u64 = 4 << 20;

/// What to call the tags that a cut makes wrong, such as `NUMBER_OF_FRAMES`.
const STATISTICS: &str = "statistics tags";

/// This crate, as the new file names what made it.
const PROGRAM: &str = concat!(env!("CARGO_PKG_NAME"), " ", env!("CARGO_PKG_VERSION"));

/// What a person called the track. Programs put their own names there if nobody did.
fn track_name(handler: &str) -> Option<&str> {
    let is_generic = handler.to_ascii_lowercase().contains("handler")
        || handler.starts_with("Core Media")
        || handler.starts_with("ISO Media file produced by");
    (!handler.is_empty() && !is_generic).then_some(handler)
}

/// A new file, worked out.
pub(crate) struct Remuxed {
    pub(crate) output: Output,

    /// The tracks that are in it, by their index in the source.
    pub(crate) tracks: Vec<u32>,

    /// What it has of the source, counted from where that starts, if that is not all.
    pub(crate) range: Option<Range<Duration>>,

    /// Whether that goes on to the end.
    pub(crate) to_end: bool,

    /// What it holds without showing it. Only MP4 can say that.
    pub(crate) hidden: Vec<Hidden>,

    pub(crate) caveats: Vec<Caveat>,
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

impl<'a> Remux<'a> {
    /// Does this VP9 block start both the color and the alpha streams? Some
    /// writers set the container keyframe flag from just one of the two.
    fn starts_both(block: &Block, input: &mut Input<'_>) -> Result<bool, ErrorKind> {
        let mut packets = block.packets();
        let mut extra = block
            .other
            .iter()
            .filter(|part| part.id == Id::BLOCK_ADDITIONS);
        let (Some(packet), Some(addition)) = (packets.next(), extra.next()) else {
            return Ok(false);
        };
        if packets.next().is_some() || extra.next().is_some() {
            return Ok(false);
        }

        let key = |prefix: &[u8]| matches!(Image::keyframe(prefix), Ok(Some(_)));
        let Some(color) = packet.payload.ranges().next() else {
            return Ok(false);
        };
        let stop = color
            .end
            .min(color.start.saturating_add(Image::KEYFRAME_PREFIX as u64));
        if !key(input.get(color.start..stop)?) {
            return Ok(false);
        }

        // Usually the addition ends with the mask. If its ID comes after
        // the mask instead, inspect the whole element within the frame limit.
        let body = &addition.body;
        let stop = body.end.min(body.start.saturating_add(Scan::CHUNK));
        let head = input.get(body.start..stop)?;
        let prefix = addition.codec_addition_prefix(head);
        if stop == body.end || prefix.is_some_and(|packet| packet.len() >= Image::KEYFRAME_PREFIX) {
            return Ok(prefix.is_some_and(key));
        }
        if body.end - body.start > Input::LARGEST_FRAME {
            return Ok(false);
        }
        let bytes = input.get(body.clone())?;
        Ok(addition.codec_addition_prefix(bytes).is_some_and(key))
    }

    /// Works out a file with the tracks that have these indices, given a way to open the source. If a `range`
    /// is given, only what is in that. The new file is of the same kind unless another is given.
    pub(crate) fn run(
        source: &Source,
        stored: &Matroska,
        mut tracks: Vec<u32>,
        range: Option<(Duration, Option<Duration>)>,
        kind: Option<DocType>,
        file: Reading,
    ) -> Result<Remuxed, ErrorKind> {
        let input = |file| Input::new(file, source.size(), Scan::CHUNK);
        let cut = match range {
            Some(range) => {
                let mut survey = Survey::new(stored, source.tracks());
                let mut scan = Scan::new(input(file.again()?));
                let mut hevc: Vec<_> = stored.tracks.iter().map(Headers::of).collect();
                let mut alpha = vec![false; stored.tracks.len()];
                for &index in &tracks {
                    let i = index as usize;
                    let track = &stored.tracks[i];
                    alpha[i] = track.codec == "V_VP9"
                        && track.video.is_some_and(|video| video.alpha_mode == 1);
                }
                while let Some(event) = scan.next()? {
                    if let Event::Block(mut block) = event {
                        let i = block.track as usize;
                        if block.key && *alpha.get(i).ok_or(ErrorKind::Changed)? {
                            block.key = stored.tracks[i].timing.packing == Packing::Whole
                                && Self::starts_both(&block, &mut scan.source)?;
                        }
                        if let Some(headers) = hevc.get_mut(i).ok_or(ErrorKind::Changed)? {
                            let packing = &stored.tracks[i].timing.packing;
                            survey.add_hevc(&mut block, headers, &mut scan.source, packing)?;
                        } else {
                            survey.add(&block, block.pts)?;
                        }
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
        caveats.extend(notes.into_iter().filter_map(Note::lost));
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
            hidden: Vec::new(),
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
            let take = cut.takes[track].as_ref();
            if let Some(step) = take.and_then(|take| take.lace(at)) {
                return self.lace(&block, place, step);
            }
            self.seen[track] += 1;
            let shown = Shown::of(&block);
            let times = take
                .zip(shown)
                .and_then(|(take, shown)| take.block_times(at, shown));
            let Some(times) = times else {
                return Ok(());
            };
            // Blocks that refer to this one by its time still do so by the old one. RFC 9559 section 5.1.3.5.5
            // wants that to be right only if possible, and players go by the order instead.
            let since = times.start.checked_sub(cut.from);
            pts = since.ok_or(ErrorKind::TimeRange)?;
            if take.is_some_and(|take| take.hidden(at)) {
                return self.index.add(place, pts, &block).map_err(refused);
            }

            // If a cut removes the next visible picture, a default duration
            // may no longer cover the hold. Store it on the last picture.
            let last = take.and_then(|take| take.last);
            let lasts = times.end.abs_diff(times.start);
            if last == Some((at, times.end)) && block.length() != Some(lasts) {
                if block.element.id == Id::SIMPLE_BLOCK && !block.invisible {
                    return self.last_picture(&block, place, pts, lasts);
                }
                if block.element.id == Id::BLOCK_GROUP {
                    block.duration = Some(lasts);
                }
            } else if block.duration.is_some() {
                let is_known = times.end < i64::MAX;
                block.duration = is_known.then(|| times.end.abs_diff(times.start));
            }
            let end = pts.saturating_add_unsigned(block.length().unwrap_or(0));
            self.ends = self.ends.max(end.max(0).unsigned_abs());
        }
        self.index.add(place, pts, &block).map_err(refused)
    }

    /// Clip each frame against its original time. A cut can begin and
    /// end inside the same lace, or start with a frame other than the first.
    fn lace(&mut self, block: &Block, place: u32, step: u64) -> Result<(), ErrorKind> {
        let track = block.track as usize;
        let cut = self.cut.as_ref().ok_or(ErrorKind::Changed)?;
        let take = cut.takes[track].as_ref().ok_or(ErrorKind::Changed)?;
        if take.whole_lace(self.seen[track], block, step) {
            let start = block.pts.ok_or(ErrorKind::TimeRange)?;
            let pts = start.checked_sub(cut.from).ok_or(ErrorKind::TimeRange)?;
            let end = pts.saturating_add_unsigned(block.length().ok_or(ErrorKind::TimeRange)?);
            self.ends = self.ends.max(end.max(0).unsigned_abs());
            self.seen[track] += block.packets().count();
            return self
                .index
                .add(place, pts, block)
                .map_err(|why| ErrorKind::refused(Some(block.track), why));
        }
        for mut packet in block.packets() {
            let at = self.seen[track];
            self.seen[track] += 1;
            let start = packet.pts.ok_or(ErrorKind::TimeRange)?;
            let end = start
                .checked_add_unsigned(step)
                .ok_or(ErrorKind::TimeRange)?;
            let Some(times) = take.times(at, &Shown::new(start..end, packet.key, true)) else {
                continue;
            };
            let pts = times
                .start
                .checked_sub(cut.from)
                .ok_or(ErrorKind::TimeRange)?;
            let lasts = times.end.abs_diff(times.start);
            packet.track = place;
            packet.pts = Some(pts);
            let known = times.end < i64::MAX;
            packet.duration = (known && lasts != step).then_some(lasts);
            self.index
                .add_packet(&packet)
                .map_err(|why| ErrorKind::refused(Some(block.track), why))?;
            if !take.hidden(at) {
                let end = if known {
                    pts.saturating_add_unsigned(lasts)
                } else {
                    pts
                };
                self.ends = self.ends.max(end.max(0).unsigned_abs());
            }
        }
        Ok(())
    }

    /// A `SimpleBlock` has no place for an explicit final duration.
    /// Store its frames separately so the last display ends at the cut.
    fn last_picture(
        &mut self,
        block: &Block,
        place: u32,
        pts: i64,
        lasts: u64,
    ) -> Result<(), ErrorKind> {
        let start = block.pts.ok_or(ErrorKind::TimeRange)?;
        let mut packets = block.packets().peekable();
        while let Some(mut packet) = packets.next() {
            let at = packet.pts.ok_or(ErrorKind::TimeRange)?.abs_diff(start);
            if at >= lasts {
                break;
            }
            let next = packets.peek().and_then(|next| next.pts);
            let end = next.map_or(lasts, |next| next.abs_diff(start).min(lasts));
            packet.track = place;
            packet.key &= at == 0;
            packet.pts = Some(pts.checked_add_unsigned(at).ok_or(ErrorKind::TimeRange)?);
            packet.duration = Some(end.checked_sub(at).ok_or(ErrorKind::TimeRange)?);
            self.index
                .add_packet(&packet)
                .map_err(|why| ErrorKind::refused(Some(block.track), why))?;
        }
        let end = pts.saturating_add_unsigned(lasts);
        self.ends = self.ends.max(end.max(0).unsigned_abs());
        Ok(())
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
