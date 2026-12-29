//! The pictures that are kept: because others depend on them (section 8.2.5), or because it is not their turn to be
//! shown yet (section C.4).

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::BitAnd;

use media_picture::{Frame, Picture, Sample};

use crate::decoder::Shown;
use crate::decoder::canvas::Pixel;
use crate::decoder::motion::{Motion, Origins};
use crate::decoder::order::{Clock, Moment};
use crate::{Error, Mark, Marking, Move, Order, SequenceSet, Slice, SliceKind, Structure};

/// All pictures that are kept.
pub(crate) struct Kept {
    /// A picture stays at its place while the next one is decoded.
    all: Vec<Entry>,

    /// Those that are to be shown next and that nobody has taken yet.
    ready: VecDeque<Shown>,

    /// The number of the last frame that others need (`PrevRefFrameNum`), if there was one.
    last: Option<u16>,

    /// When the last picture was shown.
    clock: Clock,

    /// When the current one is, and what `clock` is after it.
    next: (Moment, Clock),

    /// That of the last picture.
    set: Option<Arc<SequenceSet>>,

    /// How many pictures there were so far, which numbers them ([`Entry::id`]).
    count: u32,

    /// When the first picture that others need is shown, if the stream didn't start with one after which nothing depends
    /// on those before it. The ones that were there before are not known.
    since: Option<i32>,

    /// How many pictures that others need have to come until a lost one is surely not kept any more.
    unsure: u8,
}

/// A picture that is kept.
#[expect(clippy::struct_excessive_bools, reason = "none follows from another")]
struct Entry {
    /// Only this one has it.
    id: u32,

    /// Nothing if it is only known that it is missing. But if none of those that others need would have a picture, it is
    /// the last one before it.
    picture: Option<Picture>,

    /// Where its blocks came from, as long as others need it.
    origins: Option<Arc<Origins>>,

    /// When it is shown, next to the others.
    order: i32,

    /// The number of its frame.
    frame_num: u16,

    /// Whether nothing is known about it but this number.
    is_gap: bool,

    role: Role,

    /// Whether it is still to be shown.
    is_waiting: bool,

    time: Option<i64>,

    is_damaged: bool,

    /// Whether a picture after it is lost, and with it what that said about others. So a slice that seems to refer to
    /// this one may mean another.
    is_doubtful: bool,
}

/// What a picture is kept for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Only to be shown.
    None,

    /// For others, until enough new ones have come.
    Short,

    /// For others, under this index and until a slice says otherwise.
    Long(u8),
}

/// A picture that a slice can refer to.
pub(crate) struct Reference<S> {
    pub(crate) frame: Arc<Frame<S>>,

    /// Its number among those that are kept. The same picture can be in a list more than once.
    pub(crate) place: u8,

    /// The number that no other picture has, also later.
    pub(crate) id: u32,

    /// When it is shown, next to the others.
    pub(crate) order: i32,

    /// Whether it is kept until a slice says otherwise.
    pub(crate) is_long_term: bool,

    /// Whether a part of it is missing or broken, or it may not be the one that is meant.
    pub(crate) is_damaged: bool,
}

/// What a slice can refer to.
pub(crate) struct Lists<S> {
    /// The second one is only for B slices.
    pub(crate) all: [Vec<Reference<S>>; 2],

    /// When the picture of the slice is shown, next to them.
    pub(crate) order: i32,

    /// Where the blocks of the first picture in the second list came from. Nothing if that is not known.
    pub(crate) origins: Option<Arc<Origins>>,
}

/// How many pictures have to be kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Limits {
    /// How many can wait to be shown.
    waiting: usize,

    /// How many there can be, with those that others need.
    all: usize,
}

impl Kept {
    pub(crate) fn new() -> Self {
        Self {
            all: Vec::new(),
            ready: VecDeque::new(),
            last: None,
            clock: Clock::default(),
            next: (Moment::default(), Clock::default()),
            set: None,
            count: 0,
            since: None,
            unsure: 0,
        }
    }

    /// Makes room for the picture that this slice starts, and finds out when it is shown.
    pub(crate) fn start(&mut self, slice: &Slice) -> Result<(), Error> {
        let set = &slice.sequence;
        let is_same = |old: &Arc<SequenceSet>| {
            let shape = |set: &SequenceSet| {
                let bits = (set.luma_bits, set.chroma_bits, set.has_separate_planes);
                (set.width, set.height, set.layout, bits)
            };
            shape(old) == shape(set)
        };
        if slice.idr.is_some() || !self.set.as_ref().is_some_and(is_same) {
            self.clear();
        }
        self.set = Some(Arc::clone(set));
        self.fill_gap(set, slice.frame_num)?;
        self.next = self.clock.moment(slice)?;
        Ok(())
    }

    /// Makes all ready that were not shown yet, and forgets everything.
    pub(crate) fn clear(&mut self) {
        while self.show_next() {}
        self.forget_all();
        self.last = None;
        self.clock = Clock::default();
        self.set = None;
    }

    /// Forgets all pictures, also those that it doesn't know of.
    fn forget_all(&mut self) {
        self.all.clear();
        self.since = None;
        self.unsure = 0;
    }

    /// Adds an entry for each frame that is missing before the one with this number, as far as they would still be kept
    /// (section 8.2.5.2). A stream can leave out frames on purpose if it says so, but then nothing depends on them.
    fn fill_gap(&mut self, set: &SequenceSet, frame_num: u16) -> Result<(), Error> {
        let Some(last) = self.last else {
            return Ok(());
        };
        let before = |distance: i32| numbered(set, i32::from(frame_num) - distance);
        // Only fields can have the number of the last frame that others need.
        let missing = i32::from(numbered(set, i32::from(frame_num) - i32::from(last))) - 1;
        if missing < 0 || missing > 0 && !set.has_gaps {
            self.lose();
        }
        for distance in (1..=missing.min(set.references.into())).rev() {
            let frame_num = before(distance);
            let (moment, clock) = self.clock.missing(set, frame_num)?;
            self.clock = clock;
            self.make_room(set, frame_num);
            let picture = self.last_resort();
            let id = self.number();
            self.all.push(Entry {
                id,
                picture,
                origins: None,
                order: moment.of_frame(),
                frame_num,
                is_gap: true,
                role: Role::Short,
                is_waiting: false,
                time: None,
                is_damaged: true,
                is_doubtful: false,
            });
        }
        if missing > 0 {
            self.last = Some(before(1));
            self.show(set);
        }
        Ok(())
    }

    /// The last picture there is, unless one is still kept for others. Without it, nothing could be decoded after a loss
    /// until the next picture that doesn't depend on others, if only one is ever kept for them.
    fn last_resort(&self) -> Option<Picture> {
        let mut pictures =
            (self.all.iter().rev()).filter_map(|entry| Some((entry.role, entry.picture.as_ref()?)));
        let (_, last) = pictures.clone().next()?;
        let is_needed = pictures.any(|(role, _)| role != Role::None);
        (!is_needed).then(|| last.clone())
    }

    /// A number that no picture had before.
    fn number(&mut self) -> u32 {
        self.count = self.count.wrapping_add(1);
        self.count
    }

    /// Notes that a picture is lost, and nobody knows what it said about those that are kept.
    pub(crate) fn lose(&mut self) {
        for entry in &mut self.all {
            entry.is_doubtful = true;
        }
        // Before the first one, `since` says enough.
        if let (Some(set), Some(_)) = (&self.set, self.last) {
            self.unsure = set.references;
        }
    }

    /// Keeps the picture that [`start`](Self::start) was for, as its slices say. Then those are ready whose turn it is.
    /// What they say counts even if there is no picture, as it could not be decoded. With it comes where its blocks came
    /// from.
    pub(crate) fn store(&mut self, slice: &Slice, done: Option<(Shown, [Vec<Motion>; 2])>) {
        let set = &slice.sequence;
        if slice.importance > 0 && slice.idr.is_none() && self.last.is_none() {
            self.since = Some(self.next.0.of_frame());
        }
        if slice.structure != Structure::Frame {
            // What fields say about others is not followed yet.
            self.clock = self.next.1;
            if slice.importance > 0 {
                self.last = Some(slice.frame_num);
                self.lose();
            }
            return;
        }
        let (shown, motion) = done.unzip();
        // Those that the picture could refer to are all still there.
        let ids = self.all.iter().map(|entry| entry.id).collect();
        let origins = motion.map(|motion| Arc::new(Origins::new(motion, ids)));
        let (mut moment, mut clock) = self.next;
        let mut frame_num = slice.frame_num;
        let mut role = if slice.importance > 0 {
            Role::Short
        } else {
            Role::None
        };
        match &slice.marking {
            Marking::Idr { is_long_term, .. } => {
                if *is_long_term {
                    role = Role::Long(0);
                }
            }
            Marking::Steps(marks) => {
                for mark in marks {
                    match *mark {
                        Mark::ForgetAll => {
                            while self.show_next() {}
                            self.forget_all();
                            (moment, clock) = Clock::restarted(moment, slice.structure);
                            frame_num = 0;
                        }
                        Mark::KeepLongTerm(index) => {
                            self.forget(|entry| entry.role == Role::Long(index));
                            role = Role::Long(index);
                        }
                        _ => self.mark(set, frame_num, *mark),
                    }
                }
            }
            Marking::None | Marking::Oldest => {}
        }
        self.clock = clock;
        let is_waiting = shown.is_some();
        let time = shown.as_ref().and_then(|shown| shown.time);
        let is_damaged = shown.as_ref().is_none_or(|shown| shown.is_damaged);
        if role != Role::None {
            self.make_room(set, frame_num);
            self.last = Some(frame_num);
            self.unsure = self.unsure.saturating_sub(1);
        }
        let picture = match shown {
            Some(shown) => Some(shown.picture),
            None if role != Role::None => self.last_resort(),
            None => None,
        };
        let id = self.number();
        self.all.push(Entry {
            id,
            origins,
            order: moment.of_frame(),
            frame_num,
            is_gap: false,
            role,
            is_waiting,
            time,
            is_damaged,
            is_doubtful: false,
            picture,
        });
        self.show(set);
    }

    /// Does what a slice of the frame with this number says about another one. Nothing changes if that is not there.
    fn mark(&mut self, set: &SequenceSet, frame_num: u16, mark: Mark) {
        let lower = |distance: u32| {
            // There are at most 2^17.
            let distance = i32::try_from(distance).unwrap_or(0);
            numbered(set, i32::from(frame_num) - distance)
        };
        match mark {
            Mark::Forget(distance) => {
                let number = lower(distance);
                self.forget(|entry| entry.role == Role::Short && entry.frame_num == number);
            }
            Mark::ForgetLongTerm(number) => {
                self.forget(|entry| entry.role == Role::Long(number));
            }
            Mark::MakeLongTerm {
                lower: distance,
                index,
            } => {
                self.forget(|entry| entry.role == Role::Long(index));
                if let Some(place) = self.short(lower(distance)) {
                    self.all[place].role = Role::Long(index);
                }
            }
            Mark::LimitLongTerm(count) => {
                self.forget(|entry| matches!(entry.role, Role::Long(index) if index >= count));
            }
            Mark::ForgetAll | Mark::KeepLongTerm(_) => {}
        }
    }

    /// No other picture needs those any more that `is_unneeded` is true of.
    fn forget(&mut self, is_unneeded: impl Fn(&Entry) -> bool) {
        for entry in self.all.iter_mut().filter(|entry| is_unneeded(entry)) {
            entry.role = Role::None;
        }
    }

    /// Forgets the oldest ones until another can be kept for others. If a stream follows the rules, that is at most one
    /// (section 8.2.5.3).
    fn make_room(&mut self, set: &SequenceSet, frame_num: u16) {
        let most = usize::from(set.references.max(1));
        while self
            .all
            .iter()
            .filter(|entry| entry.role != Role::None)
            .count()
            >= most
        {
            let oldest = (self.all.iter_mut())
                .filter(|entry| entry.role != Role::None)
                .min_by_key(|entry| match entry.role {
                    Role::Long(index) => (1, index.into()),
                    _ => (0, wrapped(set, entry.frame_num, frame_num)),
                });
            if let Some(oldest) = oldest {
                oldest.role = Role::None;
            }
        }
    }

    /// Makes pictures ready until no more are kept than there can be. Then the stream has no other left to be shown
    /// before them.
    fn show(&mut self, set: &SequenceSet) {
        let limits = Limits::of(set);
        loop {
            (self.all).retain(|entry| entry.is_waiting || entry.role != Role::None);
            let waiting = self.all.iter().filter(|entry| entry.is_waiting).count();
            let is_over = waiting > limits.waiting || self.all.len() > limits.all;
            if !is_over || !self.show_next() {
                break;
            }
        }
        for entry in &mut self.all {
            if entry.role == Role::None {
                entry.origins = None;
            }
        }
    }

    /// Makes the first of the waiting ones ready, if there is any.
    fn show_next(&mut self) -> bool {
        let waiting = self.all.iter_mut().filter(|entry| entry.is_waiting);
        let Some(entry) = waiting.min_by_key(|entry| entry.order) else {
            return false;
        };
        entry.is_waiting = false;
        if let Some(picture) = &entry.picture {
            self.ready.push_back(Shown {
                picture: picture.clone(),
                time: entry.time,
                is_damaged: entry.is_damaged,
            });
        }
        true
    }

    /// The next one that is ready.
    pub(crate) fn take(&mut self) -> Option<Shown> {
        self.ready.pop_front()
    }

    /// How many are ready.
    pub(crate) fn ready(&self) -> usize {
        self.ready.len()
    }

    /// How many bytes the samples take of all that are kept or ready.
    pub(crate) fn bytes(&self) -> u64 {
        let mut kept: Vec<&Picture> = Vec::new();
        for picture in self.all.iter().filter_map(|entry| entry.picture.as_ref()) {
            // One can be in place of others that are missing.
            if !kept.iter().any(|other| is_same(other, picture)) {
                kept.push(picture);
            }
        }
        // There can be any number of these, but each is there once.
        let ready = self.ready.iter().map(|shown| &shown.picture);
        let ready = ready.filter(|picture| !kept.iter().any(|other| is_same(other, picture)));
        ready.chain(kept.iter().copied()).map(bytes).sum()
    }

    /// The place of the short-term one with this number.
    fn short(&self, frame_num: u16) -> Option<usize> {
        let is_it = |entry: &Entry| entry.role == Role::Short && entry.frame_num == frame_num;
        self.all.iter().position(is_it)
    }

    /// What a slice can refer to. For a picture that is missing, the nearest one in its list counts, or else any other.
    pub(crate) fn lists<S: Pixel>(&self, slice: &Slice) -> Result<Lists<S>, Error> {
        let mut all = [Vec::new(), Vec::new()];
        let mut origins = None;
        for (number, list) in all.iter_mut().enumerate().take(slice.lists.len()) {
            let places = self.places(slice, number);
            *list = self.references(&places)?;
            if number == 1 {
                let first = list.first().map(|first| usize::from(first.place));
                origins = first.and_then(|place| self.all[place].origins.clone());
            }
        }
        if slice.kind == SliceKind::B && self.is_unsure(&slice.sequence) {
            for reference in all.iter_mut().flatten() {
                reference.is_damaged = true;
            }
        }
        Ok(Lists {
            all,
            order: self.next.0.of_frame(),
            origins,
        })
    }

    /// Whether the lists of a B slice may lack a picture. The places in them depend on when pictures are shown, and nobody
    /// knows that of one that is lost, so all others may be at the wrong place.
    fn is_unsure(&self, set: &SequenceSet) -> bool {
        let is_early = |since: i32| {
            let known = self.all.iter().filter(|entry| entry.role != Role::None);
            // What was there before the start comes before what is there since, so it is only missed where it would be
            // the nearest, or where it would keep the second list from being like the first.
            self.next.0.of_frame() < since || known.count() == 1 && set.references > 1
        };
        self.unsure > 0 || self.since.is_some_and(is_early)
    }

    /// The places of all pictures that others need, in the order that a list of a slice starts with.
    fn ordered(&self, slice: &Slice, number: usize) -> Vec<usize> {
        let set = &slice.sequence;
        let now = self.next.0.of_frame();
        let key = |place: &usize| {
            let entry = &self.all[*place];
            match entry.role {
                Role::Long(index) => (2, i64::from(index)),
                // The latest first (section 8.2.4.2.1).
                _ if slice.kind != SliceKind::B => {
                    let number = wrapped(set, entry.frame_num, slice.frame_num);
                    (0, -i64::from(number))
                }
                // The nearest first, from those before the picture or from those after it (section 8.2.4.2.3).
                _ => {
                    let is_later = entry.order > now;
                    let order = i64::from(entry.order);
                    let order = if is_later { order } else { -order };
                    (i32::from(is_later == (number == 0)), order)
                }
            }
        };
        // Nothing says when a missing frame would be shown.
        let has_no_order = |entry: &Entry| {
            let is_stored = matches!(set.order, Order::Stored { .. });
            slice.kind == SliceKind::B && is_stored && entry.is_gap && entry.role == Role::Short
        };
        let mut places: Vec<usize> = (0..self.all.len())
            .filter(|&place| self.all[place].role != Role::None && !has_no_order(&self.all[place]))
            .collect();
        places.sort_by_key(key);
        places
    }

    /// The places of the pictures in a list of a slice. There is nothing for those that are missing.
    fn places(&self, slice: &Slice, number: usize) -> Vec<Option<usize>> {
        let set = &slice.sequence;
        let list = &slice.lists[number];
        let mut places = self.ordered(slice, number);
        // The second list should have something else to offer than the first.
        if number == 1 && places.len() > 1 && places == self.ordered(slice, 0) {
            places.swap(0, 1);
        }
        let mut places: Vec<_> = places.into_iter().map(Some).collect();
        let len = list.len.into();
        places.resize(len, None);
        // Some are moved to the front, one after the other (section 8.2.4.3).
        let mut number = i32::from(slice.frame_num);
        for (to, step) in list.moves.iter().enumerate() {
            let apart = |distance: u32| i32::try_from(distance).unwrap_or(0);
            let place = match *step {
                Move::Lower(distance) => {
                    number -= apart(distance);
                    self.short(numbered(set, number))
                }
                Move::Higher(distance) => {
                    number += apart(distance);
                    self.short(numbered(set, number))
                }
                Move::LongTerm(index) => {
                    let is_it = |entry: &Entry| entry.role == Role::Long(index);
                    self.all.iter().position(is_it)
                }
            };
            places.insert(to, place);
            let after = places.iter().skip(to + 1);
            if let Some(again) = after
                .zip(to + 1..)
                .find(|(other, _)| **other == place && place.is_some())
            {
                places.remove(again.1);
            }
            places.truncate(len);
        }
        places
    }

    /// The pictures at these places. For one that is missing, the nearest one in the list counts, or else any other.
    fn references<S: Pixel>(&self, places: &[Option<usize>]) -> Result<Vec<Reference<S>>, Error> {
        let picture = |place: Option<usize>| {
            let place = place?;
            let entry = self.all.get(place)?;
            let frame = S::frame(entry.picture.as_ref()?)?;
            Some((place, entry, frame))
        };
        let nearest = |index: usize| {
            let others = places
                .iter()
                .zip(0..)
                .filter(|(place, _)| picture(**place).is_some());
            let nearest = others.min_by_key(|(_, other)| index.abs_diff(*other));
            let any = || {
                (0..self.all.len())
                    .rev()
                    .map(Some)
                    .find(|&place| picture(place).is_some())
            };
            nearest.map(|(place, _)| *place).or_else(any).flatten()
        };
        let mut all = Vec::with_capacity(places.len());
        for (index, &place) in places.iter().enumerate() {
            let found = picture(place);
            let is_missing = found.is_none();
            let found = found.or_else(|| picture(nearest(index)));
            let (place, entry, frame) = found.ok_or(Error::NoReference)?;
            all.push(Reference {
                frame: Arc::clone(frame),
                // There are at most 33.
                place: place.to_le_bytes()[0],
                id: entry.id,
                order: entry.order,
                is_long_term: matches!(entry.role, Role::Long(_)),
                is_damaged: is_missing || entry.is_damaged || entry.is_doubtful,
            });
        }
        Ok(all)
    }
}

/// The number of a frame, of which only the lowest bits count.
fn numbered(set: &SequenceSet, number: i32) -> u16 {
    let [low, high, ..] = number.rem_euclid(1 << set.frame_num_bits).to_le_bytes();
    u16::from_le_bytes([low, high])
}

/// The number of a frame that comes before the one with the number `current`, which is negative if they started over
/// since (`FrameNumWrap`).
fn wrapped(set: &SequenceSet, frame_num: u16, current: u16) -> i32 {
    let number = i32::from(frame_num);
    if frame_num > current {
        number - (1 << set.frame_num_bits)
    } else {
        number
    }
}

/// Whether both have their samples at the same place in memory.
fn is_same(a: &Picture, b: &Picture) -> bool {
    match (a, b) {
        (Picture::Eight(a), Picture::Eight(b)) => Arc::ptr_eq(a, b),
        (Picture::Sixteen(a), Picture::Sixteen(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// How many bytes its samples take.
fn bytes(picture: &Picture) -> u64 {
    fn of<S: Sample>(frame: &Frame<S>) -> u64 {
        let samples = (0..3).map(|plane| frame.stored(plane).samples().len() as u64);
        samples.sum::<u64>() * u64::from(S::BITS / 8)
    }
    match picture {
        Picture::Eight(frame) => of(frame),
        Picture::Sixteen(frame) => of(frame),
    }
}

impl Limits {
    fn of(set: &SequenceSet) -> Self {
        let needed = usize::from(set.references.max(1));
        let stored = (set.usability.as_ref()).and_then(|usability| usability.buffering);
        // Profiles in which this flag says that no picture depends on others (section E.2.1).
        let is_alone = set.constraints.bitand(0x10) != 0
            && matches!(set.profile, 44 | 86 | 100 | 110 | 122 | 244);
        let (waiting, all) = match stored {
            // Once more than these wait, the first of them is the next one (`max_num_reorder_frames`). A stream is not to
            // need more room than it says either (`max_dec_frame_buffering`), but some of NVENC do. Showing pictures to
            // stay within that room would give them in another order.
            Some(stored) => {
                let waiting = usize::from(stored.reordered);
                (waiting, needed + waiting)
            }
            None if is_alone => (0, 0),
            None => {
                let size = set.width * set.height;
                let all = (most_macroblocks(set) / size.max(1)).min(16) as usize;
                (all, all)
            }
        };
        Self {
            waiting: if set.order == Order::AsStored {
                0
            } else {
                waiting
            },
            all: needed.max(all),
        }
    }
}

/// How many macroblocks all pictures can have that are kept (`MaxDpbMbs` in table A-1).
fn most_macroblocks(set: &SequenceSet) -> u32 {
    match set.level {
        // Level 1b.
        11 if set.constraints.bitand(0x10) != 0 && matches!(set.profile, 66 | 77 | 88) => 396,
        ..=10 => 396,
        11 => 900,
        12 | 13 | 20 => 2376,
        21 => 4752,
        22 | 30 => 8100,
        31 => 18_000,
        32 => 20_480,
        40 | 41 => 32_768,
        42 => 34_816,
        50 => 110_400,
        51 | 52 => 184_320,
        _ => 696_320,
    }
}
