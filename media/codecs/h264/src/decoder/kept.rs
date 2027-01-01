//! The pictures that are kept: because others depend on them (section 8.2.5), or because it is not their turn to be
//! shown yet (section C.4).

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem;
use core::ops::{BitAnd, BitOr, Shl};

use media_picture::{Frame, Picture, Sample};

use crate::decoder::Shown;
use crate::decoder::canvas::Pixel;
use crate::decoder::motion::Origins;
use crate::decoder::order::{Clock, Moment};
use crate::{
    Error, Interlacing, Mark, Marking, Move, Order, SequenceSet, Slice, SliceKind, Structure,
};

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

    /// The place of a frame of which only one field came so far. While a picture is decoded, that is the other field.
    half: Option<usize>,

    /// Whether a unit was lost since the last picture that may have been the first field of a frame.
    is_half_lost: bool,

    /// Whether the field at `half` may be the second one of a frame whose first one is lost. If another one follows that
    /// fits it, nobody knows whether they belong together: any number of frames in a row that no others need can have the
    /// same number.
    is_half_unsure: bool,

    /// The field that came last and its frame's number, if it was taken for the second one of a frame but may be the
    /// first one of the next.
    maybe_first: Option<(usize, u16)>,
}

/// A frame that is kept, or one field of it if the other one never came. What there is twice is for its top field and for
/// its bottom field.
#[expect(clippy::struct_excessive_bools, reason = "none follows from another")]
struct Entry {
    /// Only this one has it.
    id: u32,

    /// Nothing if it is only known that it is missing. But if none of those that others need would have a picture, it is
    /// the last one before it.
    picture: Option<Picture>,

    /// Where its blocks came from, as long as others need it. Those of a frame that is not coded as fields are the same.
    origins: [Option<Arc<Origins>>; 2],

    /// Whether it is coded as fields.
    has_fields: bool,

    /// When each field is shown, next to the others. Nothing if it is not there.
    orders: [Option<i32>; 2],

    /// The number of its frame.
    frame_num: u16,

    /// Whether nothing is known about it but this number.
    is_gap: bool,

    roles: [Role; 2],

    /// Whether others needed it when it came.
    was_needed: bool,

    /// Whether it is still to be shown.
    is_waiting: bool,

    /// That of its first field.
    time: Option<i64>,

    is_damaged: [bool; 2],

    /// Whether a picture after it is lost, and with it what that said about others. So a slice that seems to refer to
    /// this one may mean another.
    is_doubtful: bool,
}

/// What a field is kept for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Only to be shown.
    None,

    /// For others, until enough new ones have come.
    Short,

    /// For others, under this index and until a slice says otherwise.
    Long(u8),
}

/// How a slice names a picture that others need. If it belongs to a field, it names fields.
#[derive(Clone, Copy)]
enum Name {
    /// A short-term one with this number (`PicNum`), of which only the lowest bits count.
    Short(i32),

    /// A long-term one with this number (`LongTermPicNum`).
    Long(u8),
}

/// A picture that a slice can refer to.
pub(crate) struct Reference<S> {
    pub(crate) frame: Arc<Frame<S>>,

    /// Which field of the frame it is: 0 for the top one and 1 for the bottom one. Nothing if it is the whole frame.
    pub(crate) field: Option<usize>,

    /// Its number among the fields that are kept, where a frame has that of its top field. The same picture can be in a
    /// list more than once.
    pub(crate) place: u8,

    /// The number that no other field has, also later. A frame has that of its top field, which is even, and the bottom
    /// field has the next one.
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
    pub(crate) there: Option<There>,

    /// The same for macroblocks that have the rows of the top field, and of the bottom field. Empty if there can be none.
    pub(crate) fields: Vec<Lists<S>>,
}

/// Where the blocks of a picture came from, for one that is shown at about the same time.
pub(crate) struct There {
    pub(crate) origins: Arc<Origins>,

    /// Whether it is a picture of its own that only has one field.
    pub(crate) is_field: bool,

    /// Which of its fields is shown nearer to the current picture.
    pub(crate) nearer: usize,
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
            half: None,
            is_half_lost: false,
            is_half_unsure: false,
            maybe_first: None,
        }
    }

    /// Makes room for the picture that this slice starts, and finds out when it is shown.
    pub(crate) fn start(&mut self, slice: &Slice) -> Result<(), Error> {
        let half = self.half.take();
        let is_beside = half.is_some_and(|place| self.is_beside(place, slice));
        let forgets_all =
            matches!(&slice.marking, Marking::Steps(marks) if marks.contains(&Mark::ForgetAll));
        let is_start = slice.idr.is_some() || forgets_all;
        let result = match half {
            Some(place) if is_beside && !is_start => self.start_second(place, slice),
            _ => self.start_frame(slice, half.is_some(), is_beside),
        };
        if result.is_err() {
            // What it says about others is lost with it.
            self.lose();
        }
        result
    }

    /// The same for the second field of the frame at this place.
    fn start_second(&mut self, place: usize, slice: &Slice) -> Result<(), Error> {
        // Until it is stored.
        if let Some(field) = slice.structure.field() {
            self.all[place].is_damaged[field] = true;
        }
        self.next = self.clock.moment(slice)?;
        self.half = Some(place);
        Ok(())
    }

    /// The same for a frame or the first field of one. `is_after_half` is whether only one field of the last frame came,
    /// and `is_beside` whether this one is next to it, but starts anew.
    fn start_frame(
        &mut self,
        slice: &Slice,
        is_after_half: bool,
        is_beside: bool,
    ) -> Result<(), Error> {
        let set = &slice.sequence;
        if let (true, Some(old)) = (is_after_half, self.set.clone()) {
            // The other field doesn't come any more.
            self.show(&old);
        }
        let field = slice.structure.field();
        let may_be_second = match (self.maybe_first.take(), field) {
            (Some((first, frame_num)), Some(field)) => {
                first != field && frame_num == slice.frame_num && slice.importance == 0
            }
            _ => false,
        };
        // Nothing before a new start belongs to it.
        let is_half_lost = slice.idr.is_none() && (self.is_half_lost || may_be_second);
        if slice.idr.is_some() || !self.is_like_before(set) {
            self.clear();
        }
        // Until this one is stored, it may be lost itself.
        self.is_half_lost = field.is_some();
        self.set = Some(Arc::clone(set));
        self.fill_gap(set, slice.frame_num, is_beside)?;
        self.next = self.clock.moment(slice)?;
        self.is_half_lost = is_half_lost;
        Ok(())
    }

    /// Whether the picture of a slice is the other field of the frame at this place, of which only one came so far, as
    /// long as it doesn't start anew (sections 3.36 and 3.37).
    fn is_beside(&self, place: usize, slice: &Slice) -> bool {
        let entry = &self.all[place];
        let is_new = slice
            .structure
            .field()
            .is_some_and(|field| entry.orders[field].is_none());
        is_new
            && self.is_like_before(&slice.sequence)
            && entry.frame_num == slice.frame_num
            && entry.was_needed == (slice.importance > 0)
    }

    /// Whether pictures have the same shape as the last one.
    fn is_like_before(&self, set: &SequenceSet) -> bool {
        let shape = |set: &SequenceSet| {
            let bits = (set.luma_bits, set.chroma_bits, set.has_separate_planes);
            (set.width, set.height, set.layout, bits)
        };
        (self.set.as_ref()).is_some_and(|old| shape(old) == shape(set))
    }

    /// The frame whose other field is decoded now.
    pub(crate) fn half(&self) -> Option<&Picture> {
        let entry = &self.all[self.half?];
        entry.picture.as_ref().filter(|_| entry.is_waiting)
    }

    /// Makes all ready that were not shown yet, and forgets everything.
    pub(crate) fn clear(&mut self) {
        while self.show_next() {}
        self.forget_all();
        self.last = None;
        self.clock = Clock::default();
        self.set = None;
        self.is_half_lost = false;
        self.maybe_first = None;
    }

    /// Forgets all pictures, also those that it doesn't know of.
    fn forget_all(&mut self) {
        self.all.clear();
        self.half = None;
        self.since = None;
        self.unsure = 0;
    }

    /// Adds an entry for each frame that is missing before the one with this number, as far as they would still be kept
    /// (section 8.2.5.2). A stream can leave out frames on purpose if it says so, but then nothing depends on them. Next to
    /// a field of the last frame (`is_beside`), a picture can have the same number as that.
    fn fill_gap(
        &mut self,
        set: &SequenceSet,
        frame_num: u16,
        is_beside: bool,
    ) -> Result<(), Error> {
        let Some(last) = self.last else {
            return Ok(());
        };
        let before = |distance: i32| numbered(set, i32::from(frame_num) - distance);
        let missing = i32::from(numbered(set, i32::from(frame_num) - i32::from(last))) - 1;
        if missing < 0 && !is_beside || missing > 0 && !set.has_gaps {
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
                origins: [None, None],
                has_fields: false,
                orders: [Some(moment.top), Some(moment.bottom)],
                frame_num,
                is_gap: true,
                roles: [Role::Short; 2],
                was_needed: true,
                is_waiting: false,
                time: None,
                is_damaged: [true; 2],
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
        let mut pictures = (self.all.iter().rev())
            .filter_map(|entry| Some((entry.is_needed(), entry.picture.as_ref()?)));
        let (_, last) = pictures.clone().next()?;
        let is_needed = pictures.any(|(is_needed, _)| is_needed);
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

    /// Notes that a picture is lost that may be the other field of the last frame or of the next one.
    pub(crate) fn lose_half(&mut self) {
        if let Some(place) = self.half {
            self.all[place].is_damaged = [true; 2];
        } else {
            self.is_half_lost = true;
        }
    }

    /// Keeps the picture that [`start`](Self::start) was for, as its slices say. Then those are ready whose turn it is.
    /// What they say counts even if there is no picture, as it could not be decoded. With it comes where its blocks came
    /// from.
    pub(crate) fn store(&mut self, slice: &Slice, done: Option<(Shown, Origins)>) {
        let set = &slice.sequence;
        if slice.importance > 0 && slice.idr.is_none() && self.last.is_none() {
            self.since = Some(self.next.0.of(slice.structure));
        }
        let (shown, origins) = done.unzip();
        // Those that the picture could refer to are all still there.
        let ids = self
            .all
            .iter()
            .flat_map(|entry| [entry.id_of(0), entry.id_of(1)]);
        let ids = ids.collect();
        let origins = origins.map(|origins| Arc::new(origins.with_pictures(ids)));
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
                            self.free(index, self.half);
                            role = Role::Long(index);
                        }
                        _ => self.mark(set, frame_num, slice.structure, *mark),
                    }
                }
            }
            Marking::None | Marking::Oldest => {}
        }
        self.clock = clock;
        let half = self.half.take();
        let is_new = half.is_none_or(|place| !self.all[place].is_needed());
        if role != Role::None {
            if is_new {
                self.make_room(set, frame_num);
            }
            self.last = Some(frame_num);
            if half.is_none() {
                self.unsure = self.unsure.saturating_sub(1);
            }
        }
        let place = half.unwrap_or_else(|| self.add(slice, frame_num));
        let last = self.last_resort().filter(|_| role != Role::None);
        let entry = &mut self.all[place];
        let orders = [moment.top, moment.bottom];
        for field in 0..2 {
            if slice.structure.field().is_none_or(|one| one == field) {
                entry.origins[field].clone_from(&origins);
                entry.orders[field] = Some(orders[field]);
                entry.roles[field] = role;
                entry.is_damaged[field] = shown.as_ref().is_none_or(|shown| shown.is_damaged);
            }
        }
        if half.is_some() && self.is_half_unsure {
            entry.is_damaged = [true; 2];
            self.maybe_first = slice.structure.field().map(|field| (field, frame_num));
        }
        match shown {
            Some(shown) => {
                entry.picture = Some(shown.picture);
                if !entry.is_waiting {
                    entry.time = shown.time;
                }
                entry.is_waiting = true;
            }
            None if entry.picture.is_none() => entry.picture = last,
            None => {}
        }
        if half.is_none() && slice.structure != Structure::Frame {
            // The next picture may be the other field, which belongs to it.
            self.half = Some(place);
        } else {
            self.show(set);
        }
    }

    /// Adds a frame without any field so far, and gives its place.
    fn add(&mut self, slice: &Slice, frame_num: u16) -> usize {
        let id = self.number();
        let is_half_lost = mem::take(&mut self.is_half_lost);
        // Those that others need never have the same number in two frames in a row.
        self.is_half_unsure = is_half_lost && slice.importance == 0;
        self.all.push(Entry {
            id,
            picture: None,
            origins: [None, None],
            has_fields: slice.structure != Structure::Frame,
            orders: [None; 2],
            frame_num,
            is_gap: false,
            roles: [Role::None; 2],
            was_needed: slice.importance > 0,
            is_waiting: false,
            time: None,
            // Until each field is there.
            is_damaged: [is_half_lost; 2],
            is_doubtful: false,
        });
        self.all.len() - 1
    }

    /// Does what a slice of the frame with this number says about another picture. Nothing changes if that is not there.
    fn mark(&mut self, set: &SequenceSet, frame_num: u16, structure: Structure, mark: Mark) {
        let lower = |distance: u32| {
            // There are at most 2^17.
            let distance = i32::try_from(distance).unwrap_or(0);
            Name::Short(structure.number(frame_num) - distance)
        };
        match mark {
            Mark::Forget(distance) => {
                let place = self.find(set, structure, lower(distance));
                self.set_role(place, structure, Role::None);
            }
            Mark::ForgetLongTerm(number) => {
                let place = self.find(set, structure, Name::Long(number));
                self.set_role(place, structure, Role::None);
            }
            Mark::MakeLongTerm {
                lower: distance,
                index,
            } => {
                let place = self.find(set, structure, lower(distance));
                self.free(index, place.map(|place| place / 2));
                self.set_role(place, structure, Role::Long(index));
            }
            Mark::LimitLongTerm(count) => {
                self.forget(|_, role| matches!(role, Role::Long(index) if index >= count));
            }
            Mark::ForgetAll | Mark::KeepLongTerm(_) => {}
        }
    }

    /// Changes what a field is kept for, or both fields of a frame if a slice for a frame says so. Its place is that of
    /// the field, or of the top one.
    fn set_role(&mut self, place: Option<usize>, structure: Structure, role: Role) {
        if let Some(place) = place {
            let roles = &mut self.all[place / 2].roles;
            if structure == Structure::Frame {
                *roles = [role; 2];
            } else {
                roles[place % 2] = role;
            }
        }
    }

    /// No other frame has this index any more. The one at the place `but` can have one field with it, to which the other
    /// one is about to be added.
    fn free(&mut self, index: u8, but: Option<usize>) {
        let index = Role::Long(index);
        let but = but.filter(|&place| self.all[place].roles != [index; 2]);
        self.forget(|place, role| role == index && Some(place) != but);
    }

    /// No other picture needs those fields any more that `is_unneeded` is true of. It gets the place of the frame.
    fn forget(&mut self, is_unneeded: impl Fn(usize, Role) -> bool) {
        for (place, entry) in self.all.iter_mut().enumerate() {
            for role in &mut entry.roles {
                if is_unneeded(place, *role) {
                    *role = Role::None;
                }
            }
        }
    }

    /// Forgets the oldest ones until another can be kept for others. If a stream follows the rules, that is at most one
    /// (section 8.2.5.3).
    fn make_room(&mut self, set: &SequenceSet, frame_num: u16) {
        let most = usize::from(set.references.max(1));
        while self.all.iter().filter(|entry| entry.is_needed()).count() >= most {
            let oldest = (self.all.iter_mut())
                .filter(|entry| entry.is_needed())
                .min_by_key(|entry| match entry.long_term() {
                    Some(index) if !entry.is_short() => (1, index.into()),
                    _ => (0, wrapped(set, entry.frame_num, frame_num)),
                });
            if let Some(oldest) = oldest {
                oldest.roles = [Role::None; 2];
            }
        }
    }

    /// Makes pictures ready until no more are kept than there can be. Then the stream has no other left to be shown
    /// before them.
    fn show(&mut self, set: &SequenceSet) {
        let limits = Limits::of(set);
        loop {
            (self.all).retain(|entry| entry.is_waiting || entry.is_needed());
            let waiting = self.all.iter().filter(|entry| entry.is_waiting).count();
            let is_over = waiting > limits.waiting || self.all.len() > limits.all;
            if !is_over || !self.show_next() {
                break;
            }
        }
        for entry in &mut self.all {
            if !entry.is_needed() {
                entry.origins = [None, None];
            }
        }
    }

    /// Makes the first of the waiting ones ready, if there is any.
    fn show_next(&mut self) -> bool {
        let waiting = self.all.iter_mut().filter(|entry| entry.is_waiting);
        let Some(entry) = waiting.min_by_key(|entry| entry.order()) else {
            return false;
        };
        entry.is_waiting = false;
        if let Some(picture) = &entry.picture {
            self.ready.push_back(Shown {
                picture: picture.clone(),
                time: entry.time,
                is_damaged: entry.is_damaged != [false; 2],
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

    /// The place of the picture that a slice names: the number of its frame times two, and 1 more for a bottom field.
    /// Nothing if there is none, or if it is a frame of which others need only one field.
    fn find(&self, set: &SequenceSet, structure: Structure, name: Name) -> Option<usize> {
        // Two fields have the numbers of a frame, times two and 1 more for the one that is like the current one.
        let (number, field) = match (structure.field(), name) {
            (None, Name::Short(number)) => (number, None),
            (None, Name::Long(number)) => (number.into(), None),
            (Some(field), Name::Short(number)) => (number.div_euclid(2), Some((field, number))),
            (Some(field), Name::Long(number)) => {
                (i32::from(number / 2), Some((field, number.into())))
            }
        };
        let field = field.map(|(field, number)| {
            if number.rem_euclid(2) == 1 {
                field
            } else {
                1 - field
            }
        });
        let is_it = |entry: &Entry| {
            let is_same = |role: Role| match (name, role) {
                (Name::Short(_), Role::Short) => entry.frame_num == numbered(set, number),
                (Name::Long(_), Role::Long(index)) => i32::from(index) == number,
                _ => false,
            };
            match field {
                Some(field) => is_same(entry.roles[field]),
                None => entry.roles.into_iter().all(is_same),
            }
        };
        let place = self.all.iter().position(is_it)?;
        Some(2 * place + field.unwrap_or(0))
    }

    /// What a slice can refer to. For a picture that is missing, the nearest one in its list counts, or else any other.
    pub(crate) fn lists<S: Pixel>(&self, slice: &Slice) -> Result<Lists<S>, Error> {
        let mut all = [Vec::new(), Vec::new()];
        let mut there = None;
        for (number, list) in all.iter_mut().enumerate().take(slice.lists.len()) {
            let places = self.places(slice, number);
            *list = self.references(&places, slice.structure)?;
            if number == 1 {
                let first = list.first().map(|first| usize::from(first.place));
                there = first.and_then(|place| self.there(place, slice.structure));
            }
        }
        if slice.kind == SliceKind::B && self.is_unsure(slice) {
            for reference in all.iter_mut().flatten() {
                reference.is_damaged = true;
            }
        }
        let has_pairs = slice.sequence.interlacing == Interlacing::Macroblocks;
        let mut fields = Vec::new();
        if slice.structure == Structure::Frame && has_pairs {
            for structure in [Structure::TopField, Structure::BottomField] {
                fields.push(self.fields_of(&all, structure));
            }
        }
        Ok(Lists {
            all,
            order: self.next.0.of(slice.structure),
            there,
            fields,
        })
    }

    /// The same lists for a macroblock that has the rows of one field. Each frame becomes its two fields, first the one
    /// with the same rows (section 8.4.2.1).
    fn fields_of<S: Pixel>(
        &self,
        frames: &[Vec<Reference<S>>; 2],
        structure: Structure,
    ) -> Lists<S> {
        let own = structure.field().unwrap_or(0);
        let all = frames.each_ref().map(|frames| {
            let fields = frames
                .iter()
                .flat_map(|frame| [own, 1 - own].map(|field| self.field_of(frame, field)));
            fields.collect::<Vec<_>>()
        });
        let first = all[1]
            .first()
            .map(|first: &Reference<S>| usize::from(first.place));
        Lists {
            there: first.and_then(|place| self.there(place, structure)),
            all,
            order: self.next.0.of(structure),
            fields: Vec::new(),
        }
    }

    /// One field of a frame that is in a list.
    fn field_of<S: Pixel>(&self, frame: &Reference<S>, field: usize) -> Reference<S> {
        let entry = &self.all[usize::from(frame.place) / 2];
        Reference {
            frame: Arc::clone(&frame.frame),
            field: Some(field),
            // There are at most 66.
            place: frame.place + field.to_le_bytes()[0],
            id: entry.id_of(field),
            order: entry.orders[field].unwrap_or(frame.order),
            is_long_term: frame.is_long_term,
            is_damaged: frame.is_damaged,
        }
    }

    /// Where the blocks of the picture at this place came from, for a picture with this structure (table 8-6).
    fn there(&self, place: usize, structure: Structure) -> Option<There> {
        let entry = &self.all[place / 2];
        let now = self.next.0.of(structure);
        let apart = |field: usize| entry.orders[field].map(|order| order.abs_diff(now));
        let nearer = usize::from(apart(0) >= apart(1));
        let field = match (structure, entry.has_fields) {
            (_, false) => 0,
            (Structure::Frame, true) => nearer,
            (_, true) => place % 2,
        };
        Some(There {
            origins: entry.origins[field].clone()?,
            is_field: entry.has_fields,
            nearer,
        })
    }

    /// Whether the lists of a B slice may lack a picture. The places in them depend on when pictures are shown, and nobody
    /// knows that of one that is lost, so all others may be at the wrong place.
    fn is_unsure(&self, slice: &Slice) -> bool {
        let is_early = |since: i32| {
            let known = self.all.iter().filter(|entry| entry.is_needed());
            // What was there before the start comes before what is there since, so it is only missed where it would be
            // the nearest, or where it would keep the second list from being like the first.
            self.next.0.of(slice.structure) < since
                || known.count() == 1 && slice.sequence.references > 1
        };
        self.unsure > 0 || self.since.is_some_and(is_early)
    }

    /// The places of all pictures that others need, in the order that a list of a slice starts with. A place is the number
    /// of the frame times two, and 1 more for a bottom field.
    fn ordered(&self, slice: &Slice, number: usize) -> Vec<usize> {
        let set = &slice.sequence;
        let now = self.next.0.of(slice.structure);
        let key = |place: &usize| {
            let entry = &self.all[*place];
            if slice.kind == SliceKind::B {
                // The nearest first, from those before the picture or from those after it (sections 8.2.4.2.3 and
                // 8.2.4.2.4).
                let is_later = entry.order() > now;
                let order = i64::from(entry.order());
                let order = if is_later { order } else { -order };
                (i32::from(is_later == (number == 0)), order)
            } else {
                // The latest first (sections 8.2.4.2.1 and 8.2.4.2.2).
                let number = wrapped(set, entry.frame_num, slice.frame_num);
                (0, -i64::from(number))
            }
        };
        // Nothing says when a missing frame would be shown.
        let has_no_order = |entry: &Entry| {
            let is_stored = matches!(set.order, Order::Stored { .. });
            slice.kind == SliceKind::B && is_stored && entry.is_gap
        };
        let field = slice.structure.field();
        // A frame needs both of its fields.
        let has = |entry: &Entry, is_it: fn(Role) -> bool| match field {
            Some(_) => entry.roles.into_iter().any(is_it),
            None => entry.roles.into_iter().all(is_it),
        };
        let mut short: Vec<usize> = (0..self.all.len())
            .filter(|&place| {
                has(&self.all[place], Role::is_short) && !has_no_order(&self.all[place])
            })
            .collect();
        short.sort_by_key(key);
        let mut long: Vec<usize> = (0..self.all.len())
            .filter(|&place| has(&self.all[place], Role::is_long))
            .collect();
        long.sort_by_key(|&place| self.all[place].long_term());
        let Some(field) = field else {
            return short
                .into_iter()
                .chain(long)
                .map(|place| 2 * place)
                .collect();
        };
        let mut places = self.in_turn(&short, field, Role::is_short);
        places.extend(self.in_turn(&long, field, Role::is_long));
        places
    }

    /// The places of the fields of these frames that have such a role: one like the current one and one of the other kind
    /// in turn, as long as there are both (section 8.2.4.2.5).
    fn in_turn(&self, frames: &[usize], field: usize, is_it: fn(Role) -> bool) -> Vec<usize> {
        let fields = |field: usize| {
            let frames = frames.iter().copied();
            let frames = frames.filter(move |&place| is_it(self.all[place].roles[field]));
            frames.map(move |place| 2 * place + field)
        };
        let (mut same, mut other) = (fields(field), fields(1 - field));
        let mut all = Vec::new();
        loop {
            match (same.next(), other.next()) {
                (Some(one), Some(two)) => all.extend([one, two]),
                (one, two) => {
                    all.extend(one.into_iter().chain(two).chain(same).chain(other));
                    return all;
                }
            }
        }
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
        let mut number = slice.structure.number(slice.frame_num);
        for (to, step) in list.moves.iter().enumerate() {
            let apart = |distance: u32| i32::try_from(distance).unwrap_or(0);
            let name = match *step {
                Move::Lower(distance) => {
                    number -= apart(distance);
                    Name::Short(number)
                }
                Move::Higher(distance) => {
                    number += apart(distance);
                    Name::Short(number)
                }
                Move::LongTerm(number) => Name::Long(number),
            };
            let place = self.find(set, slice.structure, name);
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
    fn references<S: Pixel>(
        &self,
        places: &[Option<usize>],
        structure: Structure,
    ) -> Result<Vec<Reference<S>>, Error> {
        let picture = |place: Option<usize>| {
            let place = place?;
            let entry = self.all.get(place / 2)?;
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
                    .map(|place| Some(2 * place + structure.field().unwrap_or(0)))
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
            let field = structure.field().map(|_| place % 2);
            all.push(Reference {
                frame: Arc::clone(frame),
                field,
                // There are at most 66.
                place: place.to_le_bytes()[0],
                id: entry.id_of(place % 2),
                order: field
                    .and_then(|field| entry.orders[field])
                    .unwrap_or_else(|| entry.order()),
                is_long_term: entry.roles[place % 2].is_long(),
                is_damaged: is_missing
                    || entry.is_doubtful
                    || field.map_or(entry.is_damaged != [false; 2], |field| {
                        entry.is_damaged[field]
                    }),
            });
        }
        Ok(all)
    }
}

impl Structure {
    /// The number of a picture in a frame with this number, as slices count from it (`CurrPicNum`).
    fn number(self, frame_num: u16) -> i32 {
        match self {
            Self::Frame => frame_num.into(),
            _ => 2 * i32::from(frame_num) + 1,
        }
    }
}

impl Role {
    fn is_short(self) -> bool {
        self == Self::Short
    }

    fn is_long(self) -> bool {
        matches!(self, Self::Long(_))
    }
}

impl Entry {
    /// Whether others need any of it.
    fn is_needed(&self) -> bool {
        self.roles != [Role::None; 2]
    }

    /// Whether any of it is kept until enough new ones have come.
    fn is_short(&self) -> bool {
        self.roles.contains(&Role::Short)
    }

    /// The index under which any of it is kept.
    fn long_term(&self) -> Option<u8> {
        self.roles.into_iter().find_map(|role| match role {
            Role::Long(index) => Some(index),
            _ => None,
        })
    }

    /// When it is shown, next to the others. It is when the first of its fields is, as far as they are there.
    fn order(&self) -> i32 {
        self.orders.into_iter().flatten().min().unwrap_or(0)
    }

    /// The number that only one of its fields has.
    fn id_of(&self, field: usize) -> u32 {
        self.id.shl(1_u32).bitor(u32::from(field == 1))
    }
}

/// The number of a frame, of which only the lowest bits count (`MaxFrameNum`).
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
