//! The reader: from bytes at known offsets to events.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::cmp;
use core::ops::Range;

use crate::code::{Head, Unread};
use crate::field::{Field, Notes};
use crate::fragment::{Fragments, Known, Tracks};
use crate::layout::{Defaults, TimedWord};
use crate::{Atom, Code, Error, ErrorKind, FileType, Movie, Samples, Track};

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

/// Something in the file.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Event {
    /// The `ftyp` atom. The oldest `QuickTime` files have none.
    FileType(FileType),

    /// Facts about the whole movie. Comes before every track.
    Movie(Movie),

    /// A track, after any fault in it. All of them come before the first samples.
    Track(Box<Track>),

    /// Samples of one track. Those that `moov` describes come first, a track at a time, whatever
    /// the order their data is in. Then come those of each fragment.
    Samples(Box<Samples>),

    /// An atom this crate steps over, such as `mdat`, `free` or `udta`. Those inside a track or a
    /// track's part of a fragment are with the [`Track`] or [`Samples`] instead, unless that had to be
    /// left out.
    Atom(Atom),

    /// Something is wrong, but only here, and reading goes on. What it names is left out: a value,
    /// a track, or samples.
    Damaged(Error),

    /// Bytes that are not part of the movie start here: another file, or a few stray ones. They are
    /// not read; a [`Reader`] made with [`Reader::starting_at`] can try.
    Trailing(u64),
}

/// Reads one MP4 or `QuickTime` file, fragmented or not, doing no I/O itself.
///
/// Call [`read`](Self::read) with whatever bytes are at hand until it returns [`Step::Done`]. When
/// it needs others it says which. It asks for the atoms that describe the movie and never for
/// frames, so a caller that can seek reads only a small part of the file.
#[derive(Debug)]
pub struct Reader {
    /// Offset of the next atom to read.
    at: u64,

    /// Length of the input, once known.
    len: Option<u64>,

    /// Where the file starts, which offsets stored in it count from.
    origin: u64,

    phase: Phase,

    /// Whether an `ftyp` has been read.
    typed: bool,

    /// Tracks by ID, once `moov` has been read.
    tracks: Option<Tracks>,

    /// Read but not yet returned.
    ready: VecDeque<Event>,

    /// Start of the atom that `ready` or the last event came from.
    kept: u64,

    /// Start of the atom last stepped over.
    last: u64,

    /// Start of the first `mdat`, while what describes it is still to come.
    data: Option<u64>,
}

/// Which part of the file comes next.
#[derive(Clone, Debug)]
enum Phase {
    /// The first atom, which tells whether this is such a file at all.
    Start,

    Atoms,

    Done,
    Failed(Error),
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
    /// Largest of any other atom.
    const MAX_HELD: u64 = 16 << 20;

    /// The bytes at hand from `at` on.
    fn from(&self, at: u64) -> &'a [u8] {
        let skip = at
            .checked_sub(self.at)
            .and_then(|skip| usize::try_from(skip).ok());
        skip.and_then(|skip| self.bytes.get(skip..))
            .unwrap_or_default()
    }

    /// Fails if the input is known to end before `range` does.
    fn check(&self, range: &Range<u64>) -> Result<(), Error> {
        if self.len.is_some_and(|len| range.end > len) {
            return Err(Error::new(range.start, ErrorKind::Truncated));
        }
        Ok(())
    }

    /// The size and code at `at`.
    fn head(&self, at: u64) -> Result<Head, Stop> {
        let near = self.from(at);
        let near = &near[..cmp::min(near.len(), Head::MAX)];
        let needed = match Head::read(near) {
            Ok(head) => return Ok(head),
            Err(Unread::Short(needed)) => needed,
            Err(Unread::Bad) => return Err(Error::new(at, ErrorKind::BadAtom).into()),
        };
        let truncated = Error::new(at, ErrorKind::Truncated);
        let range = at..at.checked_add(needed).ok_or(truncated)?;
        self.check(&range)?;
        Err(Stop::Need(range))
    }

    /// An atom with its contents. If they are not at hand it asks for the size and code too,
    /// because the next call starts from those again.
    fn whole(&self, atom: Atom) -> Result<Field<'a>, Stop> {
        let most = if atom.code == Code::MOOV {
            Reader::MAX_MOVIE
        } else {
            Self::MAX_HELD
        };
        let length = atom.body.end - atom.body.start;
        if length > most {
            return Err(atom.error(ErrorKind::TooLarge(atom.code)).into());
        }
        self.check(&atom.range())?;
        let length = usize::try_from(length).ok();
        let bytes = length.and_then(|length| self.from(atom.body.start).get(..length));
        let bytes = bytes.ok_or(Stop::Need(atom.range()))?;
        Ok(Field { atom, bytes })
    }
}

impl Default for Reader {
    fn default() -> Self {
        Self::new()
    }
}

impl Reader {
    /// Largest `moov` that is held whole. An hour of film takes a few megabytes.
    pub(crate) const MAX_MOVIE: u64 = 256 << 20;

    /// Most tracks a file may have.
    pub(crate) const MAX_TRACKS: usize = 4096;

    /// A reader for a file that starts at offset 0.
    #[must_use]
    pub const fn new() -> Self {
        Self::starting_at(0)
    }

    /// A reader for a file that starts at `offset`, such as the one inside a motion photo. Every
    /// offset it takes and gives still counts from 0.
    #[must_use]
    pub const fn starting_at(offset: u64) -> Self {
        Self {
            at: offset,
            len: None,
            origin: offset,
            phase: Phase::Start,
            typed: false,
            tracks: None,
            ready: VecDeque::new(),
            kept: offset,
            last: offset,
            data: None,
        }
    }

    /// Says where the input ends. Call it at the start for a file, and on reaching the end for a
    /// pipe.
    ///
    /// Knowing it early means an atom is reported only if all of it is there. From a pipe that is
    /// cut short, the last one is reported before the error, although some of it never arrives.
    pub const fn set_len(&mut self, len: u64) {
        self.len = Some(len);
    }

    /// The oldest offset that the reader or the event just returned still needs. A pipe can drop
    /// everything before it, except for frames it wants: [`Samples`] say where those are. Take what
    /// you need of an event's bytes before calling [`read`](Self::read) again.
    ///
    /// While `moov` is still to come it stays at the first `mdat`, because nothing says yet what
    /// that holds. A pipe then has to hold everything between, and can give up instead when
    /// [`Step::Need`] starts too far ahead.
    #[must_use]
    pub fn retain_from(&self) -> u64 {
        let kept = cmp::min(self.kept, self.at);
        self.data.map_or(kept, |data| cmp::min(data, kept))
    }

    /// Reads on, given that `bytes` are the input's from offset `at`.
    ///
    /// Bytes other than the ones it last asked for are fine: it asks again. An error is final, and
    /// every later call returns it again.
    ///
    /// # Errors
    /// If the input is not such a file, ends early, or is damaged so that the next atom can't be
    /// found. Everything before the fault has been returned by then.
    pub fn read(&mut self, at: u64, bytes: &[u8]) -> Result<Step, Error> {
        let left = self.len.map(|len| len.saturating_sub(at));
        let left = left.and_then(|left| usize::try_from(left).ok());
        let input = Input {
            at,
            bytes: left.and_then(|left| bytes.get(..left)).unwrap_or(bytes),
            len: self.len,
        };
        loop {
            if let Some(event) = self.ready.pop_front() {
                return Ok(Step::Event(event));
            }
            if self.tracks.is_some() {
                self.data = None;
            }
            let read = match &self.phase {
                Phase::Start => self.start(&input),
                Phase::Atoms => self.atom(&input),
                Phase::Done => return Ok(Step::Done),
                Phase::Failed(error) => return Err(error.clone()),
            };
            match read {
                Ok(()) => {}
                Err(Stop::Need(range)) => {
                    self.kept = self.at;
                    return Ok(Step::Need(range));
                }
                Err(Stop::Fail(fault)) => self.phase = Phase::Failed(fault),
            }
        }
    }

    /// Checks that the file starts with an atom that such files start with.
    fn start(&mut self, input: &Input<'_>) -> Result<(), Stop> {
        let not_mp4 = Error::new(self.at, ErrorKind::NotMp4);
        let head = match input.head(self.at) {
            Err(Stop::Fail(Error {
                kind: ErrorKind::BadAtom,
                ..
            })) => return Err(not_mp4.into()),
            head => head?,
        };
        if !head.code.starts_file() {
            return Err(not_mp4.into());
        }
        self.phase = Phase::Atoms;
        Ok(())
    }

    /// Reads the next atom at the top of the file.
    fn atom(&mut self, input: &Input<'_>) -> Result<(), Stop> {
        if self.len.is_some_and(|len| len < self.at) {
            // A pipe ended inside the atom just stepped over.
            return Err(Error::new(self.last, ErrorKind::Truncated).into());
        }
        let left = self.len.map(|len| len - self.at);
        if left == Some(0) {
            return self.finish();
        }
        if self.tracks.is_some() && left.is_some_and(|left| left < 8) {
            self.ready.push_back(Event::Trailing(self.at));
            return self.finish();
        }
        let head = input.head(self.at)?;
        let atom = match (head.place(self.at, None)?, self.len) {
            (Some(atom), _) => atom,
            (None, Some(len)) => head.until(self.at, len, None),
            (None, None) if matches!(head.code, Code::MOOV | Code::MOOF | Code::FTYP) => {
                return Err(Error::new(self.at, ErrorKind::OpenSize(head.code)).into());
            }
            (None, None) => {
                let atom = head.until(self.at, u64::MAX, None);
                self.step_over(atom);
                return self.finish();
            }
        };
        match atom.code {
            Code::FTYP if self.typed || self.tracks.is_some() => {
                self.emit(Event::Trailing(atom.at), atom.at);
                self.finish()
            }
            Code::FTYP => {
                let field = input.whole(atom)?;
                let end = field.atom.body.end;
                let read = FileType::read(&field);
                self.typed = true;
                self.emit(read.map_or_else(Event::Damaged, Event::FileType), end);
                Ok(())
            }
            Code::MOOV if self.tracks.is_none() => {
                let field = input.whole(atom)?;
                self.kept = field.atom.at;
                self.at = field.atom.body.end;
                self.movie(&field)?;
                Ok(())
            }
            Code::MOOF => {
                let missing = atom.error(ErrorKind::Missing(Code::MOOV));
                let mut tracks = self.tracks.take().ok_or(missing)?;
                let field = input.whole(atom);
                let read = field.map(|field| {
                    self.kept = field.atom.at;
                    self.at = field.atom.body.end;
                    self.fragment(&field, &mut tracks)
                });
                self.tracks = Some(tracks);
                Ok(read??)
            }
            _ => {
                input.check(&atom.range())?;
                if atom.code == Code::MOOV {
                    let again = atom.error(ErrorKind::Duplicate(Code::MOOV));
                    self.ready.push_back(Event::Damaged(again));
                }
                self.step_over(atom);
                Ok(())
            }
        }
    }

    /// Ends the file here.
    fn finish(&mut self) -> Result<(), Stop> {
        if self.tracks.is_none() {
            return Err(Error::new(self.origin, ErrorKind::Missing(Code::MOOV)).into());
        }
        self.phase = Phase::Done;
        Ok(())
    }

    /// Reports `atom` without reading it.
    fn step_over(&mut self, atom: Atom) {
        let end = atom.body.end;
        let is_data = atom.code == Code::MDAT;
        self.last = atom.at;
        if is_data && self.tracks.is_none() {
            self.data = self.data.or(Some(atom.at));
        }
        self.emit(Event::Atom(atom), end);
        if is_data {
            self.kept = end;
        }
    }

    /// Queues what was read from here, and goes on to `next`.
    fn emit(&mut self, event: Event, next: u64) {
        self.kept = self.at;
        self.ready.push_back(event);
        self.at = next;
    }

    /// Queues what reading an atom turned up besides its values.
    fn emit_notes(&mut self, notes: &mut Notes) {
        let other = notes.take_other().into_iter().map(Event::Atom);
        self.ready.extend(other);
        let faults = notes.take_faults().into_iter().map(Event::Damaged);
        self.ready.extend(faults);
    }

    /// Reads `moov`.
    fn movie(&mut self, moov: &Field<'_>) -> Result<(), Error> {
        let mut notes = Notes::new();
        let mut header = None;
        let mut extends = None;
        let mut list = Vec::new();
        let mut crowded = None;
        for child in moov.children() {
            // After a fault here the rest of the movie can't be read, but what came before can.
            let Some(child) = notes.checked(child) else {
                break;
            };
            let slot = match child.code() {
                Code::MVHD => &mut header,
                Code::MVEX => &mut extends,
                Code::TRAK => {
                    if list.len() < Self::MAX_TRACKS {
                        list.push(child);
                    } else {
                        crowded.get_or_insert(child.atom.error(ErrorKind::TooManyTracks));
                    }
                    continue;
                }
                _ => {
                    notes.other(child.atom);
                    continue;
                }
            };
            if slot.is_some() {
                notes.fault(child.atom.error(ErrorKind::Duplicate(child.code())));
            } else {
                *slot = Some(child);
            }
        }
        let header = header.ok_or(moov.atom.error(ErrorKind::Missing(Code::MVHD)));
        let movie =
            header.and_then(|mvhd| Movie::read(&mvhd, moov.atom.clone(), extends.is_some()));
        self.emit_notes(&mut notes);
        let mut movie = movie?;

        // The fragment duration is in mvex with the defaults that need
        // track IDs. Report it with the movie, before even a damaged track.
        let read = self.read_tracks(&mut movie, &list, extends.as_ref(), &mut notes);
        self.ready.push_front(Event::Movie(movie));
        read?;
        crowded.map_or(Ok(()), Err)
    }

    fn read_tracks(
        &mut self,
        movie: &mut Movie,
        list: &[Field<'_>],
        extends: Option<&Field<'_>>,
        notes: &mut Notes,
    ) -> Result<(), Error> {
        let mut tracks = Tracks::default();
        let mut samples = Vec::new();
        for trak in list {
            let index = u32::try_from(tracks.known.len()).expect("there are few");
            let read = Track::read(trak, index, movie, self.origin, notes);
            let read = read.and_then(|(track, found)| {
                if tracks.known.contains_key(&track.id) {
                    for atom in track.other {
                        notes.other(atom);
                    }
                    return Err(trak.atom.error(ErrorKind::Duplicate(Code::TKHD)));
                }
                let end = found.as_ref().and_then(Samples::end);
                tracks.known.insert(track.id, Known::new(&track, end));
                Ok((track, found))
            });
            let read = notes.checked(read);
            notes.overflow(&movie.atom)?;
            // A track that can't be used leaves its unknown atoms here too.
            self.emit_notes(notes);
            if let Some((track, found)) = read {
                self.ready.push_back(Event::Track(Box::new(track)));
                samples.extend(found.filter(|found| found.sample_count() > 0));
            }
        }
        if let Some(extends) = extends {
            movie.fragment_duration = Self::defaults(extends, &mut tracks, notes);
        }
        notes.overflow(&movie.atom)?;
        self.emit_notes(notes);
        let samples = samples.into_iter().map(Box::new);
        self.ready.extend(samples.map(Event::Samples));
        self.tracks = Some(tracks);
        Ok(())
    }

    /// Reads `mvex`, which has values that fragments may leave out.
    fn defaults(mvex: &Field<'_>, tracks: &mut Tracks, notes: &mut Notes) -> Option<u64> {
        let mut duration = None;
        let mut seen = false;
        for child in mvex.children() {
            let Some(child) = notes.checked(child) else {
                break;
            };
            if child.code() == Code::MEHD {
                if seen {
                    notes.fault(child.atom.error(ErrorKind::Duplicate(Code::MEHD)));
                } else {
                    seen = true;
                    let header = notes.checked(child.layout(TimedWord::decode_prefix));
                    duration = header.map(|word| word.time.ticks());
                }
                continue;
            }
            if child.code() != Code::TREX {
                notes.other(child.atom);
                continue;
            }
            let Some(trex) = notes.checked(child.layout(Defaults::decode_prefix)) else {
                continue;
            };
            match tracks.known.get_mut(&trex.track) {
                None => notes.fault(child.atom.error(ErrorKind::UnknownTrack(trex.track))),
                Some(track) if track.defaults.is_some() => {
                    notes.fault(child.atom.error(ErrorKind::Duplicate(Code::TREX)));
                }
                Some(track) => track.defaults = Some(trex),
            }
        }
        duration
    }

    /// Reads `moof`.
    fn fragment(&mut self, moof: &Field<'_>, tracks: &mut Tracks) -> Result<(), Error> {
        let mut notes = Notes::new();
        let mut fragments = Fragments {
            moof,
            origin: self.origin,
            // The first one's data is placed from the start of `moof`.
            end: Some(moof.atom.at),
        };
        for child in moof.children() {
            let Some(child) = notes.checked(child) else {
                // It may hold samples of any track.
                tracks.lose_time();
                break;
            };
            // Each takes far more memory once read, even without samples.
            let samples = if child.code() == Code::TRAF && notes.has_room() {
                let samples = fragments.read(&child, tracks, &mut notes);
                notes.checked(samples)
            } else {
                notes.other(child.atom);
                None
            };
            notes.overflow(&moof.atom)?;
            self.emit_notes(&mut notes);
            self.ready.extend(samples.map(Box::new).map(Event::Samples));
        }
        self.emit_notes(&mut notes);
        Ok(())
    }
}
