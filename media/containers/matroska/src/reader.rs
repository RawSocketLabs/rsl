//! The reader: from bytes at known offsets to events.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::cmp;
use core::ops::Range;

use media_types::Discard;

use crate::block::{Block, Head as BlockHead};
use crate::ebml::{Element, Field, Head, Id, Notes, Placed, Unread};
use crate::info::{Header, Info, Segment};
use crate::track::Track;
use crate::{Error, ErrorKind};

/// What a [`Reader`] wants next.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// It can go no further without these bytes, all in one call. More, in both directions, does no
    /// harm.
    Need(Range<u64>),

    /// It read something.
    Event(Event),

    /// The file is finished.
    Done,
}

/// Something in the file, in the order the file holds it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Event {
    /// The EBML header. Always first.
    Header(Header),

    /// The Segment, which holds everything that follows.
    Segment(Segment),

    /// Facts about the whole file. Comes before every track.
    Info(Info),

    /// A track. All of them come before the first block, and after any fault in one.
    Track(Box<Track>),

    /// A block of one or more frames.
    Block(Block),

    /// An element this crate steps over, such as Tags, Cues or Void. A second Info or Tracks is
    /// reported this way too.
    Element(Element),

    /// Something is wrong, but only here, and reading goes on. What it names is left out: a value,
    /// track or block, or the rest of a `BlockGroup` or Cluster whose contents can't be followed.
    Damaged(Error),

    /// Bytes after the Segment start here. They are not read; a [`Reader`] made with
    /// [`Reader::starting_at`] can try.
    Trailing(u64),
}

/// Reads one Matroska or `WebM` file, doing no I/O itself.
///
/// Call [`read`](Self::read) with whatever bytes are at hand until it returns [`Step::Done`]. When
/// it needs others it says which. It asks for headers and never for frames, so a caller that can
/// seek reads only a small part of the file.
#[derive(Debug)]
pub struct Reader {
    /// Offset of the next element to read.
    at: u64,

    /// Length of the input, once known.
    len: Option<u64>,

    phase: Phase,
    segment: Segment,

    /// Where the `SeekHead` says Info and Tracks are.
    listed: BTreeMap<Id, u64>,

    /// Where Info and Tracks were found.
    found: BTreeMap<Id, u64>,

    /// Reading an Info or Tracks that sits after the first Cluster, which is at `back`.
    detour: Option<Detour>,

    /// Nanoseconds per Segment Tick, once Info has been read.
    scale: Option<u32>,

    /// Tracks that came before Info, which they need the scale from.
    held: Vec<Track>,

    /// Tracks by the number blocks name them by.
    tracks: BTreeMap<u64, Known>,

    cluster: Option<Cluster>,
    group: Option<Group>,

    /// Read but not yet returned.
    ready: VecDeque<Event>,

    /// Nothing that `ready`, `held`, `group` or the last event came from starts before this, and a
    /// detour does not come back to before it.
    kept: u64,
}

/// Which part of the file comes next.
#[derive(Clone, Debug)]
enum Phase {
    Header,

    /// Between the EBML header and the Segment.
    Prologue,

    Segment,

    /// After the Segment.
    Epilogue,

    Done,
    Failed(Error),
}

/// A trip to an element further on.
#[derive(Clone, Copy, Debug)]
struct Detour {
    wanted: Id,
    back: u64,
}

/// What blocks need to know about their track.
#[derive(Clone, Copy, Debug)]
struct Known {
    index: u32,
    frame: Option<u64>,

    /// Whether its times are in the Segment's ticks.
    timed: bool,
}

/// The Cluster being read.
#[derive(Clone, Copy, Debug)]
struct Cluster {
    /// Where it ends, or `None` if its size was left open.
    end: Option<u64>,

    /// Its time in Segment Ticks, once read.
    time: Option<u64>,
}

/// The `BlockGroup` being read.
#[derive(Debug)]
struct Group {
    element: Element,
    block: Option<BlockHead>,
    duration: Option<u64>,
    padding: Option<i64>,

    /// It names no block that it depends on.
    key: bool,

    other: Vec<Element>,
}

/// Why the reader stopped before it had an event.
enum Stop {
    Need(Range<u64>),
    Fail(Error),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Self::Fail(error)
    }
}

/// The bytes at hand.
#[derive(Clone, Copy)]
struct Input<'a> {
    at: u64,
    bytes: &'a [u8],
    len: Option<u64>,
}

impl<'a> Input<'a> {
    /// Largest contents that are held whole.
    const MAX_HELD: u64 = 4 << 20;

    /// The bytes at hand from `at` on.
    fn from(&self, at: u64) -> &'a [u8] {
        let skip = at
            .checked_sub(self.at)
            .and_then(|skip| usize::try_from(skip).ok());
        skip.and_then(|skip| self.bytes.get(skip..))
            .unwrap_or_default()
    }

    /// The first `len` bytes inside `element`. If they are not at hand it asks for the ID and size
    /// too, because the next call starts from those again.
    fn body(&self, element: &Element, len: u64) -> Result<&'a [u8], Stop> {
        let start = element.body.start;
        let end = start + len;
        self.check(&(element.at..end))?;
        let wanted = usize::try_from(len).ok();
        let bytes = wanted.and_then(|wanted| self.from(start).get(..wanted));
        bytes.ok_or(Stop::Need(element.at..end))
    }

    /// Fails if the input is known to end before `range` does.
    fn check(&self, range: &Range<u64>) -> Result<(), Error> {
        if self.len.is_some_and(|len| range.end > len) {
            return Err(Error::new(range.start, ErrorKind::Truncated));
        }
        Ok(())
    }

    /// Asks for the `len` bytes at `at`, unless the input can't have them.
    fn need(&self, at: u64, len: u64) -> Stop {
        let truncated = Error::new(at, ErrorKind::Truncated);
        let range = at.checked_add(len).map(|end| at..end).ok_or(truncated);
        let checked = range.and_then(|range| self.check(&range).map(|()| range));
        checked.map_or_else(Stop::Fail, Stop::Need)
    }

    /// The element at `at`, inside a parent that ends at `end` or has no known end.
    fn element(&self, at: u64, end: Option<u64>) -> Result<Placed, Stop> {
        let near = self.from(at);
        let near = &near[..cmp::min(near.len(), Head::MAX)];
        match Head::read(near) {
            Ok(head) => Ok(head.place(at, end)?),
            Err(Unread::Short(needed)) => Err(self.need(at, needed as u64)),
            Err(Unread::Bad) => Err(Error::new(at, ErrorKind::BadElement).into()),
        }
    }

    /// An element with its contents.
    fn whole(&self, element: Element) -> Result<Field<'a>, Stop> {
        if element.len() > Self::MAX_HELD {
            return Err(element.error(ErrorKind::TooLarge(element.id)).into());
        }
        let bytes = self.body(&element, element.len())?;
        Ok(Field { element, bytes })
    }

    /// The header of the block in `element`, or `None` if it does not describe its contents.
    fn block(&self, element: &Element) -> Result<Option<BlockHead>, Stop> {
        let mut wanted = 32;
        loop {
            let length = cmp::min(wanted, element.len());
            let seen = self.body(element, length)?;
            match BlockHead::read(seen, &element.body) {
                Ok(head) => return Ok(Some(head)),
                Err(Unread::Short(needed)) if length < cmp::min(element.len(), Self::MAX_HELD) => {
                    // At least double, so that a long lace is not read again for every byte.
                    wanted = cmp::max(needed as u64, 2 * wanted);
                }
                Err(_) => return Ok(None),
            }
        }
    }
}

impl Default for Reader {
    fn default() -> Self {
        Self::new()
    }
}

impl Reader {
    /// Most tracks a file may list.
    pub(crate) const MAX_TRACKS: usize = 4096;

    /// Largest contents of an element that has to be read whole, such as Tracks.
    pub(crate) const MAX_HELD: u64 = Input::MAX_HELD;

    /// Most elements kept from one `BlockGroup`.
    const MAX_GROUP: usize = 1024;

    /// A reader for a file that starts at offset 0.
    #[must_use]
    pub const fn new() -> Self {
        Self::starting_at(0)
    }

    /// A reader for a file whose EBML header is at `offset`, such as one that follows another.
    /// Every offset it takes and gives still counts from 0.
    #[must_use]
    pub const fn starting_at(offset: u64) -> Self {
        Self {
            at: offset,
            len: None,
            phase: Phase::Header,
            segment: Segment {
                start: offset,
                end: None,
            },
            listed: BTreeMap::new(),
            found: BTreeMap::new(),
            detour: None,
            scale: None,
            held: Vec::new(),
            tracks: BTreeMap::new(),
            cluster: None,
            group: None,
            ready: VecDeque::new(),
            kept: offset,
        }
    }

    /// Says where the input ends. Call it at the start for a file, and on reaching the end for a
    /// pipe.
    ///
    /// Knowing it early means a block is reported only if all of it is there. From a pipe that is
    /// cut short, the last block may be reported although its frames never arrive.
    pub const fn set_len(&mut self, len: u64) {
        self.len = Some(len);
    }

    /// The oldest offset that still matters: to the event just returned, or to one still to come.
    /// A pipe can drop everything before it, so take what you need of an event's bytes before
    /// calling [`read`](Self::read) again.
    ///
    /// It stays at the first Cluster while the reader looks for Info or Tracks further on, because
    /// it comes back. A pipe then has to hold everything between, and can give up instead when
    /// [`Step::Need`] starts too far ahead.
    #[must_use]
    pub const fn retain_from(&self) -> u64 {
        self.kept
    }

    /// Reads on, given that `bytes` are the input's from offset `at`.
    ///
    /// Bytes other than the ones it last asked for are fine: it asks again. An error is final, and
    /// every later call returns it again.
    ///
    /// # Errors
    /// If the input is not Matroska, ends early, or is damaged so that the next element can't be
    /// found. Everything before the fault has been returned by then, except for tracks that were
    /// waiting for an Info that never came: their times have no meaning without it.
    pub fn read(&mut self, at: u64, bytes: &[u8]) -> Result<Step, Error> {
        let left = self.len.map(|len| len.saturating_sub(at));
        let left = left.and_then(|left| usize::try_from(left).ok());
        let input = Input {
            at,
            // A buffer may be longer than the file.
            bytes: left.and_then(|left| bytes.get(..left)).unwrap_or(bytes),
            len: self.len,
        };
        loop {
            if let Some(event) = self.ready.pop_front() {
                return Ok(Step::Event(event));
            }
            let read = match &self.phase {
                Phase::Header => self.header(&input),
                Phase::Prologue => self.prologue(&input),
                Phase::Segment if self.group.is_some() => self.group_child(&input),
                Phase::Segment if self.cluster.is_some() => self.cluster_child(&input),
                Phase::Segment => self.segment_child(&input),
                Phase::Epilogue => self.epilogue(&input),
                Phase::Done => return Ok(Step::Done),
                Phase::Failed(error) => return Err(error.clone()),
            };
            match read {
                Ok(()) => {}
                Err(Stop::Need(range)) => {
                    // Every event so far has been returned, and the caller is back for more.
                    if self.held.is_empty() && self.group.is_none() {
                        self.kept = self.detour.map_or(self.at, |detour| detour.back);
                    }
                    return Ok(Step::Need(range));
                }
                Err(Stop::Fail(fault)) => self.recover(fault),
            }
        }
    }

    /// Steps over what `fault` spoils. Inside a group or Cluster whose end is known that is the
    /// rest of it; anywhere else the place is lost.
    fn recover(&mut self, fault: Error) {
        let group = self.group.take().map(|group| group.element.body.end);
        let end = group.or_else(|| self.cluster.take().and_then(|cluster| cluster.end));
        match end {
            Some(end) if fault.kind != ErrorKind::Truncated => {
                self.at = end;
                self.ready.push_back(Event::Damaged(fault));
            }
            _ => self.phase = Phase::Failed(fault),
        }
    }

    fn header(&mut self, input: &Input<'_>) -> Result<(), Stop> {
        let not_ebml = Error::new(self.at, ErrorKind::NotEbml);
        let ebml = match input.element(self.at, None) {
            Ok(placed) if placed.id == Id::EBML => placed.closed()?,
            Err(Stop::Fail(Error {
                kind: ErrorKind::BadElement,
                ..
            }))
            | Ok(_) => {
                return Err(not_ebml.into());
            }
            Err(stop) => return Err(stop),
        };
        let end = ebml.body.end;
        let field = input.whole(ebml)?;
        let mut notes = Notes::new();
        let header = Header::read(&field, &mut notes)?;
        notes.overflow(&field.element)?;
        self.emit(Event::Header(header), end);
        self.phase = Phase::Prologue;
        Ok(())
    }

    fn prologue(&mut self, input: &Input<'_>) -> Result<(), Stop> {
        let placed = input.element(self.at, None)?;
        match placed.id {
            Id::SEGMENT => {
                self.segment = Segment {
                    start: placed.start,
                    end: placed.end,
                };
                self.emit(Event::Segment(self.segment), placed.start);
                self.phase = Phase::Segment;
                Ok(())
            }
            Id::VOID => self.step_over(input, placed.closed()?),
            other => Err(Error::new(self.at, ErrorKind::Misplaced(other)).into()),
        }
    }

    /// Whether the parent being read, which ends at `end` or has no known end, ends here.
    fn ends_here(&self, end: Option<u64>) -> bool {
        // With no size, a parent can last until the input does.
        end.or(self.segment.end).or(self.len) == Some(self.at)
    }

    fn segment_child(&mut self, input: &Input<'_>) -> Result<(), Stop> {
        if let Some(detour) = self.detour {
            return self.follow(input, detour);
        }
        if self.ends_here(None) {
            return self.end_segment();
        }
        let placed = input.element(self.at, self.segment.end)?;
        match placed.id {
            Id::EBML | Id::SEGMENT if self.segment.end.is_none() => self.end_segment(),
            Id::EBML | Id::SEGMENT => {
                Err(Error::new(self.at, ErrorKind::Misplaced(placed.id)).into())
            }
            Id::CLUSTER => self.start_cluster(placed),
            Id::INFO | Id::TRACKS if self.found.get(&placed.id) == Some(&placed.at) => {
                // Read already, on a detour.
                self.at = placed.closed()?.body.end;
                Ok(())
            }
            Id::INFO | Id::TRACKS if !self.found.contains_key(&placed.id) => {
                self.describe(input, placed.closed()?)
            }
            Id::SEEK_HEAD => {
                let element = placed.closed()?;
                if element.len() <= Input::MAX_HELD {
                    self.list(&input.whole(element.clone())?);
                }
                self.step_over(input, element)
            }
            _ => self.step_over(input, placed.closed()?),
        }
    }

    fn end_segment(&mut self) -> Result<(), Stop> {
        if self.found.contains_key(&Id::INFO) {
            self.phase = Phase::Epilogue;
            Ok(())
        } else {
            Err(Error::new(self.at, ErrorKind::Missing(Id::INFO)).into())
        }
    }

    /// Opens the Cluster at `placed`, or sets off to an Info or Tracks that it needs first.
    fn start_cluster(&mut self, placed: Placed) -> Result<(), Stop> {
        let wanted = [Id::INFO, Id::TRACKS]
            .into_iter()
            .find(|id| !self.found.contains_key(id));
        let Some(wanted) = wanted else {
            self.cluster = Some(Cluster {
                end: placed.end,
                time: None,
            });
            self.at = placed.start;
            return Ok(());
        };
        // Each is looked for once, so a list that is wrong can't send the reader in circles.
        // Everything before here has been read, and a pipe may have dropped it.
        let ahead = |listed: &u64| *listed > placed.at;
        let listed = self.listed.remove(&wanted).filter(ahead);
        let missing = Error::new(self.at, ErrorKind::Missing(wanted));
        self.detour = Some(Detour {
            wanted,
            back: self.at,
        });
        self.at = listed.ok_or(missing)?;
        Ok(())
    }

    /// Reads the element a detour was made for, and goes back.
    fn follow(&mut self, input: &Input<'_>, detour: Detour) -> Result<(), Stop> {
        let missing = Error::new(detour.back, ErrorKind::Missing(detour.wanted));
        let placed = match input.element(self.at, self.segment.end) {
            Ok(placed) if placed.id == detour.wanted => placed,
            Err(Stop::Need(range)) => return Err(Stop::Need(range)),
            _ => return Err(missing.into()),
        };
        self.describe(input, placed.closed()?)?;
        self.at = detour.back;
        self.detour = None;
        Ok(())
    }

    /// Notes where a `SeekHead` says Info and Tracks are. It is only a hint, so faults in it are
    /// passed over, and so is one too large to hold.
    fn list(&mut self, seek_head: &Field<'_>) {
        for seek in seek_head
            .children()
            .flatten()
            .filter(|child| child.id() == Id::SEEK)
        {
            let (mut id, mut position) = (None, None);
            for child in seek.children().flatten() {
                match child.id() {
                    Id::SEEK_ID => id = child.uint().ok(),
                    Id::SEEK_POSITION => position = child.uint().ok(),
                    _ => {}
                }
            }
            let id = id.and_then(|id| u32::try_from(id).ok()).map(Id::from_raw);
            let at = position.and_then(|position| self.segment.start.checked_add(position));
            if let (Some(id @ (Id::INFO | Id::TRACKS)), Some(at)) = (id, at) {
                self.listed.entry(id).or_insert(at);
            }
        }
    }

    /// Reads Info or Tracks.
    fn describe(&mut self, input: &Input<'_>, element: Element) -> Result<(), Stop> {
        let field = input.whole(element)?;
        let Element { id, at, body } = field.element.clone();
        if id == Id::INFO {
            self.info(&field)?;
        } else {
            self.track_list(&field)?;
        }
        self.found.insert(id, at);
        self.at = body.end;
        if let Some(scale) = self.scale {
            for mut track in self.held.drain(..) {
                track.timing.grain = scale;
                self.ready.push_back(Event::Track(Box::new(track)));
            }
        }
        Ok(())
    }

    fn info(&mut self, field: &Field<'_>) -> Result<(), Error> {
        let mut notes = Notes::new();
        let info = Info::read(field, &mut notes)?;
        notes.overflow(&field.element)?;
        self.scale = Some(info.timestamp_scale);
        let faults = notes.take_faults().into_iter().map(Event::Damaged);
        self.ready.extend(faults);
        self.ready.push_back(Event::Info(info));
        Ok(())
    }

    fn track_list(&mut self, tracks: &Field<'_>) -> Result<(), Error> {
        let mut notes = Notes::new();
        for child in tracks.children() {
            // After a fault here the rest of the list can't be read, but what follows it can.
            let Some(child) = notes.checked(child) else {
                break;
            };
            let track = if child.id() == Id::TRACK_ENTRY {
                let index = u32::try_from(self.tracks.len()).expect("there are few");
                let track = Track::read(&child, index, &mut notes);
                notes.checked(track.and_then(|track| self.register(track)))
            } else {
                notes.other(child.element.clone());
                None
            };
            notes.overflow(&tracks.element)?;
            if self.tracks.len() > Self::MAX_TRACKS {
                return Err(child.element.error(ErrorKind::TooManyTracks));
            }
            // An entry that can't be used leaves its unknown elements here too.
            let other = notes.take_other().into_iter().map(Event::Element);
            self.ready.extend(other);
            let faults = notes.take_faults().into_iter().map(Event::Damaged);
            self.ready.extend(faults);
            self.held.extend(track);
        }
        let fault = notes.take_faults().into_iter().map(Event::Damaged);
        self.ready.extend(fault);
        Ok(())
    }

    /// Lets blocks name `track`, unless they could mean an earlier one.
    fn register(&mut self, track: Track) -> Result<Track, Error> {
        if self.tracks.contains_key(&track.number) {
            return Err(track.element.error(ErrorKind::Duplicate(Id::TRACK_NUMBER)));
        }
        let known = Known {
            index: track.index,
            frame: track.timing.frame,
            timed: track.is_timed(),
        };
        self.tracks.insert(track.number, known);
        Ok(track)
    }

    fn cluster_child(&mut self, input: &Input<'_>) -> Result<(), Stop> {
        let cluster = self.cluster.expect("only called inside one");
        if self.ends_here(cluster.end) {
            self.cluster = None;
            return Ok(());
        }
        let placed = input.element(self.at, cluster.end.or(self.segment.end))?;
        if placed.id.ends_cluster() {
            if cluster.end.is_some() {
                return Err(Error::new(self.at, ErrorKind::Misplaced(placed.id)).into());
            }
            self.cluster = None;
            return Ok(());
        }
        let element = placed.closed()?;
        match element.id {
            Id::TIMESTAMP => {
                let field = input.whole(element)?;
                let mut time = cluster.time;
                let fault = field.fill(&mut time, Field::uint).err();
                self.cluster = Some(Cluster { time, ..cluster });
                self.ready.extend(fault.map(Event::Damaged));
                self.at = field.element.body.end;
                Ok(())
            }
            Id::SIMPLE_BLOCK => {
                input.check(&element.range())?;
                let head = input.block(&element)?;
                self.at = element.body.end;
                let group = Group::new(element);
                let block = head
                    .ok_or(group.element.error(ErrorKind::BadBlock))
                    .and_then(|head| self.block(head, group));
                self.ready
                    .push_back(block.map_or_else(Event::Damaged, Event::Block));
                Ok(())
            }
            Id::BLOCK_GROUP => {
                self.at = element.body.start;
                self.group = Some(Group::new(element));
                Ok(())
            }
            _ => self.step_over(input, element),
        }
    }

    fn group_child(&mut self, input: &Input<'_>) -> Result<(), Stop> {
        let mut group = self.group.take().expect("only called inside one");
        if self.at == group.element.body.end {
            let missing = group.element.error(ErrorKind::Missing(Id::BLOCK));
            let head = group.block.take().ok_or(missing);
            let block = head.and_then(|head| self.block(head, group));
            self.ready
                .push_back(block.map_or_else(Event::Damaged, Event::Block));
            return Ok(());
        }
        let read = group.child(input, self.at);
        self.group = Some(group);
        let (end, fault) = read?;
        self.ready.extend(fault.map(Event::Damaged));
        self.at = end;
        Ok(())
    }

    /// The block with header `head`, whose other facts are in `group`.
    fn block(&self, head: BlockHead, group: Group) -> Result<Block, Error> {
        let Group {
            element,
            duration,
            padding,
            key,
            other,
            ..
        } = group;
        let simple = element.id == Id::SIMPLE_BLOCK;
        let unknown = element.error(ErrorKind::UnknownTrack(head.number));
        let track = *self.tracks.get(&head.number).ok_or(unknown)?;
        let untimed = element.error(ErrorKind::Missing(Id::TIMESTAMP));
        let cluster = self
            .cluster
            .and_then(|cluster| cluster.time)
            .ok_or(untimed)?;
        let scale = self.scale.expect("a Cluster is entered only after Info");
        let out_of_range = element.error(ErrorKind::TimeRange);
        let ticks = i128::from(cluster) + i128::from(head.time);
        let pts = i64::try_from(ticks * i128::from(scale)).map_err(|_| out_of_range.clone())?;
        let duration = duration.map(|ticks| ticks.checked_mul(scale.into()));
        let duration = duration
            .map(|ticks| ticks.ok_or(out_of_range.clone()))
            .transpose()?;
        let padding = padding.unwrap_or(0);
        let (start, end) = if padding < 0 {
            (padding, 0)
        } else {
            (0, padding)
        };
        let block = Block {
            track: track.index,
            pts: track.timed.then_some(pts),
            duration: duration.filter(|_| track.timed),
            key: if simple { head.is_key() } else { key },
            discard: Discard {
                start: start.unsigned_abs(),
                end: end.unsigned_abs(),
            },
            invisible: head.is_invisible(),
            discardable: simple && head.is_discardable(),
            element,
            other,
            frame: track.frame,
            frames: head.frames,
            stored: head.stored,
            scale,
        };
        let last = block.frames.len() - 1;
        let fits = block.pts.is_none() || block.frame.is_none() || block.pts_after(last).is_some();
        if fits { Ok(block) } else { Err(out_of_range) }
    }

    fn epilogue(&mut self, input: &Input<'_>) -> Result<(), Stop> {
        if self.len != Some(self.at) {
            if input.from(self.at).is_empty() {
                return Err(input.need(self.at, 1));
            }
            self.ready.push_back(Event::Trailing(self.at));
        }
        self.phase = Phase::Done;
        Ok(())
    }

    /// Reports `element` without reading it.
    fn step_over(&mut self, input: &Input<'_>, element: Element) -> Result<(), Stop> {
        input.check(&element.range())?;
        let end = element.body.end;
        self.emit(Event::Element(element), end);
        Ok(())
    }

    /// Queues what was read from here, and goes on to `next`.
    fn emit(&mut self, event: Event, next: u64) {
        self.ready.push_back(event);
        self.at = next;
    }
}

impl Group {
    /// What is known before looking inside `element`.
    const fn new(element: Element) -> Self {
        Self {
            element,
            block: None,
            duration: None,
            padding: None,
            key: true,
            other: Vec::new(),
        }
    }

    /// Reads the child at `at`. Returns where it ends, and any fault that spoils only itself.
    fn child(&mut self, input: &Input<'_>, at: u64) -> Result<(u64, Option<Error>), Stop> {
        let child = input.element(at, Some(self.element.body.end))?.closed()?;
        let end = child.body.end;
        let fault = match child.id {
            Id::BLOCK => {
                input.check(&child.range())?;
                match (input.block(&child)?, &self.block) {
                    (None, _) => Some(child.error(ErrorKind::BadBlock)),
                    (Some(_), Some(_)) => Some(child.error(ErrorKind::Duplicate(child.id))),
                    (head, None) => {
                        self.block = head;
                        None
                    }
                }
            }
            Id::BLOCK_DURATION => input
                .whole(child)?
                .fill(&mut self.duration, Field::uint)
                .err(),
            Id::DISCARD_PADDING => input
                .whole(child)?
                .fill(&mut self.padding, Field::int)
                .err(),
            id => {
                input.check(&child.range())?;
                if self.other.len() == Reader::MAX_GROUP {
                    return Err(self
                        .element
                        .error(ErrorKind::TooLarge(self.element.id))
                        .into());
                }
                self.key &= id != Id::REFERENCE_BLOCK;
                self.other.push(child);
                None
            }
        };
        Ok((end, fault))
    }
}
