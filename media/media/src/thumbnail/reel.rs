//! Which picture of a track is on when.

use std::time::Duration;

use media_types::{Clock, Edit};

use crate::exact::Exact;
use crate::splice::lane::{Lane, Placed};
use crate::{ErrorKind, Refusal};

/// The pictures of a track in the order they are shown, and how it plays them.
#[derive(Debug)]
pub(super) struct Reel {
    /// All of them, and those that are missing.
    all: Vec<Still>,

    /// Those that can be decoded without others.
    keys: Vec<Still>,

    placed: Vec<Placed>,
    clock: Clock,

    /// When the source starts, on the same timeline as `placed`.
    start: Exact,
}

/// A picture of a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Still {
    /// When it is shown, in ticks of the track.
    pts: i64,

    /// Which of the packets it is in the order they are decoded. `None` if it is missing.
    place: Option<usize>,
}

/// A picture, and when it comes on, on the source's timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shown {
    still: Still,
    time: Exact,
}

/// The picture that is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Choice {
    /// Which of the packets it is.
    pub(super) place: usize,

    /// When it comes on, from the start of the source.
    pub(super) at: Duration,

    /// The time that was asked for, if another picture is on then.
    pub(super) instead_of: Option<Duration>,

    /// Whether that one is missing.
    pub(super) is_missing: bool,
}

impl Placed {
    /// Whether it shows anything: the last may be said to take no time.
    fn is_on(&self) -> bool {
        let is_open = self.edit.length().is_none();
        !matches!(self.edit, Edit::Empty(_)) && (is_open || self.from < self.to)
    }

    /// Which time of the track it starts at, and how fast it goes on from there. That is 0 if it stands still.
    const fn motion(&self) -> Option<(i64, i32)> {
        match self.edit {
            Edit::Play { start, .. } => Some((start, Exact::NORMAL)),
            Edit::Hold { at, .. } => Some((at, 0)),
            Edit::Scaled { start, rate, .. } => Some((start, rate)),
            Edit::Empty(_) => None,
        }
    }

    fn is_backwards(&self) -> bool {
        self.motion().is_some_and(|(_, rate)| rate < 0)
    }
}

impl Reel {
    /// Pictures to look at. More than that is no video, and would take too much memory.
    const MOST: usize = 1 << 24;

    /// The pictures of `lane` in a source that starts at `start`.
    pub(super) fn new(
        lane: &Lane<'_>,
        start: Exact,
        suppressed: &[usize],
    ) -> Result<Self, ErrorKind> {
        let track = lane.described.index;
        if lane.available > Self::MOST {
            return Err(ErrorKind::no_picture(track, Refusal::TooManyFrames));
        }
        let still = |pts, place| Still { pts, place };
        let visible = || {
            lane.times().filter(|&(place, ..)| {
                lane.all.is_visible(place) && suppressed.binary_search(&place).is_err()
            })
        };
        let there = visible().map(|(place, pts, _)| still(pts, Some(place)));
        let missing = lane.missing_times().map(|pts| still(pts, None));
        let mut all: Vec<_> = there.chain(missing).collect();
        let keys = visible().filter(|&(.., is_key)| is_key);
        let mut keys: Vec<_> = keys
            .map(|(place, pts, _)| still(pts, Some(place)))
            .collect();
        all.sort_unstable();
        keys.sort_unstable();
        Ok(Self {
            all,
            keys,
            placed: lane.placed().ok_or(ErrorKind::TimeRange)?,
            clock: lane.clock(),
            start,
        })
    }

    /// Chooses the picture that is on at `at`, or the last keyframe until then if `is_keyframe`. If nothing is on yet, it
    /// is the first. Without a time it is the last keyframe within the first tenth, or else the first. If it shows none,
    /// it is the picture after a tenth, unless `is_keyframe`.
    pub(super) fn choose(
        &self,
        track: u32,
        at: Option<Duration>,
        is_keyframe: bool,
    ) -> Result<Choice, ErrorKind> {
        let end = self.placed.iter().rfind(|placed| placed.is_on());
        let nothing = || ErrorKind::no_picture(track, Refusal::NothingShown);
        let end = end.ok_or_else(nothing)?.to;
        let after_start = |time: Exact| time.minus(self.start).map(Exact::duration);
        let time = if let Some(at) = at {
            Exact::of_duration(at)
        } else {
            let length = end.minus(self.start);
            length.and_then(|length| length.at_speed(10 * Exact::NORMAL))
        };
        let time = time.and_then(|time| time.plus(self.start));
        let limit = time.zip(Exact::of_duration(Exact::AFTER));
        let limit = limit.and_then(|(time, after)| time.plus(after));
        let (time, limit) = time.zip(limit).ok_or(ErrorKind::TimeRange)?;

        let key = self.last_before(limit, &self.keys)?;
        let on = self.last_before(limit, &self.all)?;
        // The last picture may be said to last no time, and is still there when it starts.
        let is_over = time >= end && on.is_none_or(|on| on.time < time);
        if at.is_some() && is_over {
            let end = after_start(end).ok_or(ErrorKind::TimeRange)?;
            return Err(ErrorKind::PastEnd {
                end,
                is_damaged: false,
            });
        }
        let is_exact = !is_keyframe && (at.is_some() || key.is_none());
        let chosen = if is_exact {
            let mut before = self.placed.iter().rev();
            let playing = before.find(|placed| placed.from < limit && placed.is_on());
            if playing.is_some_and(Placed::is_backwards) {
                return Err(ErrorKind::no_picture(track, Refusal::Speed));
            }
            on.ok_or_else(nothing)?
        } else {
            key.ok_or(ErrorKind::NoKeyframe)?
        };
        let is_same = on.is_some_and(|on| on.still == chosen.still);
        let is_missing = on.is_some_and(|on| on.still.place.is_none());
        let chosen_at = after_start(chosen.time).ok_or(ErrorKind::TimeRange)?;
        let not_there = Refusal::NotThere {
            at: at.unwrap_or(chosen_at),
        };
        let place = chosen.still.place;
        Ok(Choice {
            place: place.ok_or_else(|| ErrorKind::no_picture(track, not_there))?,
            at: chosen_at,
            instead_of: at.filter(|_| !is_same || chosen.time >= limit),
            is_missing: at.is_some() && is_missing,
        })
    }

    /// The last picture of `stills` that comes on before `limit`, or else the first that is ever shown. What runs backwards
    /// is passed over.
    ///
    /// # Errors
    /// [`ErrorKind::TimeRange`] if a time can't be counted. To go on would give another picture without a word.
    fn last_before(&self, limit: Exact, stills: &[Still]) -> Result<Option<Shown>, ErrorKind> {
        let on = || self.placed.iter().filter(|placed| placed.is_on());
        for placed in on().rev().filter(|placed| placed.from < limit) {
            if let Some(last) = self.last_of(placed, limit, stills)? {
                return Ok(Some(last));
            }
        }
        for placed in on() {
            if let Some(first) = self.next_of(placed, stills)? {
                return Ok(Some(first));
            }
        }
        Ok(None)
    }

    /// The last of `stills` that `placed` shows before `limit`.
    fn last_of(
        &self,
        placed: &Placed,
        limit: Exact,
        stills: &[Still],
    ) -> Result<Option<Shown>, ErrorKind> {
        let Some((start, _)) = placed.motion().filter(|&(_, rate)| rate > 0) else {
            return Ok(self.first_of(placed, stills));
        };
        let is_open = placed.edit.length().is_none();
        let end = if is_open { limit } else { limit.min(placed.to) };
        let end = self.ticks_until(placed, end).ok_or(ErrorKind::TimeRange)?;
        match Self::before(stills, end) {
            Some(last) if last.pts >= start => self.shown(placed, last).map(Some),
            _ => Ok(self.first_of(placed, stills)),
        }
    }

    /// Before which time of the track everything is that `placed` has shown until `end`, if it plays forwards.
    fn ticks_until(&self, placed: &Placed, end: Exact) -> Option<i64> {
        let (start, rate) = placed.motion()?;
        let progress = end.minus(placed.from)?.of_speed(rate)?;
        let end = Exact::new(start, self.clock)?.plus(progress)?;
        let whole = end.whole_ticks_of(self.clock)?;
        let is_whole = Exact::new(whole, self.clock)? == end;
        whole.checked_add(i64::from(!is_whole))
    }

    /// The first of `stills` that `placed` shows.
    fn next_of(&self, placed: &Placed, stills: &[Still]) -> Result<Option<Shown>, ErrorKind> {
        let first = self.first_of(placed, stills);
        let Some((start, _)) = placed.motion().filter(|&(_, rate)| rate > 0) else {
            return Ok(first);
        };
        let next = stills.partition_point(|still| still.pts < start);
        match (first, stills.get(next)) {
            (None, Some(next)) => {
                let shown = self.shown(placed, *next)?;
                let is_open = placed.edit.length().is_none();
                Ok((is_open || shown.time < placed.to).then_some(shown))
            }
            _ => Ok(first),
        }
    }

    /// The picture that is on when `placed` starts, if it is one of `stills`.
    fn first_of(&self, placed: &Placed, stills: &[Still]) -> Option<Shown> {
        let (start, rate) = placed.motion()?;
        let end = start.saturating_add(1);
        let still = Self::before(&self.all, end)?;
        let is_one = rate >= 0 && Self::before(stills, end) == Some(still);
        is_one.then_some(Shown {
            still,
            time: placed.from,
        })
    }

    /// The last of `stills` that is shown before `end`.
    fn before(stills: &[Still], end: i64) -> Option<Still> {
        let count = stills.partition_point(|still| still.pts < end);
        stills[..count].last().copied()
    }

    /// When `placed` gets to `still`, which is not before its start.
    fn shown(&self, placed: &Placed, still: Still) -> Result<Shown, ErrorKind> {
        let time = || {
            let (start, rate) = placed.motion()?;
            let start = Exact::new(start, self.clock)?;
            let after = Exact::new(still.pts, self.clock)?.minus(start)?;
            placed.from.plus(after.at_speed(rate)?)
        };
        let time = time().ok_or(ErrorKind::TimeRange)?;
        Ok(Shown { still, time })
    }
}

#[cfg(test)]
mod tests {
    use media_types::Span;
    use proptest::collection::vec;
    use proptest::prelude::*;
    use proptest::sample::Index;

    use super::*;

    /// A tick of the track lasts 10 ms.
    const TRACK: u32 = 100;

    /// Lengths of edits are counted in ticks of this one, as in MP4.
    const MOVIE: u32 = 300;

    fn exact(ticks: i64, rate: u32) -> Exact {
        Exact::new(ticks, Clock::per_second(rate)).expect("a small number")
    }

    /// Edits one after another, and when each is on.
    fn place(edits: &[Edit], end: i64) -> Vec<Placed> {
        let mut at = Exact::ZERO;
        let placed = edits.iter().map(|&edit| {
            let from = at;
            let length = match (edit.length(), edit.start()) {
                (Some(length), _) => Exact::of_span(length),
                (None, start) => Some(exact((end - start.expect("it plays")).max(0), TRACK)),
            };
            at = from.plus(length.expect("short")).expect("short");
            Placed { edit, from, to: at }
        });
        placed.collect()
    }

    /// Everything that comes on, by going through all pictures for each edit. Nothing is said to come on in one that runs
    /// backwards.
    fn events(reel: &Reel) -> Vec<Shown> {
        let mut events = Vec::new();
        for placed in reel.placed.iter().filter(|placed| placed.is_on()) {
            let (start, rate) = match placed.edit {
                Edit::Empty(_) => continue,
                Edit::Play { start, .. } => (start, 1 << 16),
                Edit::Hold { at, .. } => (at, 0),
                Edit::Scaled { start, rate, .. } => (start, rate),
            };
            for (nth, &still) in reel.all.iter().enumerate() {
                let next = reel.all.get(nth + 1);
                let is_first = still.pts <= start && next.is_none_or(|next| next.pts > start);
                if is_first && rate >= 0 {
                    let time = placed.from;
                    events.push(Shown { still, time });
                }
                if still.pts > start && rate > 0 {
                    let after = exact((still.pts - start) << 16, TRACK * rate.unsigned_abs());
                    let time = placed.from.plus(after).expect("short");
                    if placed.edit.length().is_none() || time < placed.to {
                        events.push(Shown { still, time });
                    }
                }
            }
        }
        events
    }

    fn edit(end: i64) -> impl Strategy<Value = Edit> {
        let length = (0..200_u64).prop_map(|ticks| Span::new(ticks, Clock::per_second(MOVIE)));
        let start = -2..end + 2;
        let rate = prop_oneof![Just(-1 << 16), Just(1 << 15), Just(3 << 16), Just(100_000)];
        prop_oneof![
            1 => length.clone().prop_map(Edit::Empty),
            4 => (start.clone(), length.clone())
                .prop_map(|(start, length)| Edit::Play { start, length: Some(length) }),
            1 => start.clone().prop_map(|start| Edit::Play { start, length: None }),
            1 => (start.clone(), length.clone()).prop_map(|(at, length)| Edit::Hold { at, length }),
            2 => (start, length, rate).prop_map(|(start, length, rate)| Edit::Scaled {
                start,
                length: Some(length),
                rate,
            }),
        ]
    }

    /// Pictures of 1 to 4 ticks each, some of them keyframes and some missing, and some edits.
    fn reel() -> impl Strategy<Value = Reel> {
        let stills = vec((1..5_i64, 0..6_u8), 1..20);
        let reel = stills.prop_flat_map(|stills| {
            let end: i64 = stills.iter().map(|(ticks, _)| ticks).sum();
            (Just(stills), vec(edit(end), 1..5), Just(end))
        });
        reel.prop_map(|(stills, edits, end)| {
            let mut pts = 0;
            let (mut all, mut keys) = (Vec::new(), Vec::new());
            for (place, (ticks, kind)) in stills.into_iter().enumerate() {
                let place = (kind > 0).then_some(place);
                let still = Still { pts, place };
                all.push(still);
                keys.extend((kind > 3).then_some(still));
                pts += ticks;
            }
            Reel {
                all,
                keys,
                placed: place(&edits, end),
                clock: Clock::per_second(TRACK),
                start: Exact::ZERO,
            }
        })
    }

    proptest! {
        /// Both ways to ask, at any time and right at the edges of what is shown.
        #[test]
        fn it_is_the_last_one_that_came_on(
            reel in reel(),
            any in 0..3000_u64,
            nth: Index,
            around in -2..3_i64,
            is_at_event: bool,
        ) {
            let events = events(&reel);
            let mut at = Duration::from_millis(any);
            if is_at_event && !events.is_empty() {
                let event = nth.get(&events).time.duration();
                let around_it = i64::try_from(event.as_nanos()).unwrap() + around * 500_000;
                at = Duration::from_nanos(u64::try_from(around_it).unwrap_or(0));
            }
            let end = reel.placed.iter().rfind(|placed| placed.is_on()).map(|placed| placed.to);
            let limit = Exact::of_duration(at + Duration::from_millis(1)).unwrap();
            let last = |events: &[Shown]| {
                let last = events.iter().rfind(|event| event.time < limit);
                last.or(events.first()).copied()
            };
            let mut of_keys = events.clone();
            of_keys.retain(|event| reel.keys.contains(&event.still));
            let (on, key) = (last(&events), last(&of_keys));
            let time = Exact::of_duration(at).unwrap();
            let is_over = end.is_none_or(|end| time >= end) && on.is_none_or(|on| on.time < time);

            let chosen = reel.choose(0, Some(at), true);
            match (chosen, key) {
                (Err(ErrorKind::NoKeyframe), None) => {}
                (Err(ErrorKind::NoPicture { reason: Refusal::NothingShown, .. }), None) => {
                    prop_assert_eq!(end, None);
                }
                (Err(ErrorKind::PastEnd { end: said, .. }), _) => {
                    prop_assert!(is_over);
                    prop_assert_eq!(said, end.unwrap().duration());
                }
                (Ok(chosen), Some(key)) => {
                    prop_assert!(!is_over);
                    prop_assert_eq!(Some(chosen.place), key.still.place);
                    prop_assert_eq!(chosen.at, key.time.duration());
                    let on = on.unwrap();
                    let is_other = on.still != key.still || key.time >= limit;
                    prop_assert_eq!(chosen.instead_of, is_other.then_some(at));
                    prop_assert_eq!(chosen.is_missing, on.still.place.is_none());
                }
                other => prop_assert!(false, "{:?}", other),
            }

            let before = reel.placed.iter().rfind(|placed| placed.is_on() && placed.from < limit);
            let is_backwards = before.is_some_and(Placed::is_backwards);
            let is_there = on.is_some_and(|on| on.still.place.is_some());
            match reel.choose(0, Some(at), false) {
                Ok(chosen) => {
                    prop_assert!(!is_over && !is_backwards);
                    let on = on.unwrap();
                    prop_assert_eq!(Some(chosen.place), on.still.place);
                    prop_assert_eq!(chosen.at, on.time.duration());
                    prop_assert_eq!(chosen.instead_of, (on.time >= limit).then_some(at));
                    prop_assert!(!chosen.is_missing);
                }
                Err(ErrorKind::NoPicture { reason: Refusal::Speed, .. }) => {
                    prop_assert!(is_backwards && !is_over);
                }
                Err(ErrorKind::NoPicture { reason: Refusal::NotThere { .. }, .. }) => {
                    prop_assert!(!is_there && !is_backwards && !is_over);
                }
                Err(ErrorKind::NoPicture { reason: Refusal::NothingShown, .. }) => {
                    prop_assert_eq!(on, None);
                }
                Err(ErrorKind::PastEnd { .. }) => prop_assert!(is_over),
                Err(other) => prop_assert!(false, "{:?}", other),
            }
        }

        /// Without a time, it is never after a tenth unless nothing is on before.
        #[test]
        fn it_is_from_the_first_tenth(reel in reel()) {
            let mut events = events(&reel);
            if events.iter().any(|event| reel.keys.contains(&event.still)) {
                events.retain(|event| reel.keys.contains(&event.still));
            }
            let end = reel.placed.iter().rfind(|placed| placed.is_on()).map(|placed| placed.to);
            let tenth = end.map(|end| end.duration() / 10);
            // One that comes on less than a millisecond later is meant too.
            let limit = tenth.map(|tenth| tenth + Duration::from_millis(1));
            let last = events.iter().rfind(|event| Some(event.time.duration()) < limit);
            let expected = last.or(events.first());
            match reel.choose(0, None, false) {
                Ok(chosen) => {
                    let expected = expected.unwrap();
                    prop_assert_eq!(Some(chosen.place), expected.still.place);
                    prop_assert_eq!(chosen.at, expected.time.duration());
                    prop_assert_eq!((chosen.instead_of, chosen.is_missing), (None, false));
                }
                Err(ErrorKind::NoPicture { reason, .. }) => match reason {
                    Refusal::NothingShown => prop_assert_eq!(events.len(), 0),
                    Refusal::NotThere { .. } => {
                        prop_assert_eq!(expected.unwrap().still.place, None);
                    }
                    Refusal::Speed => {
                        prop_assert!(reel.placed.iter().any(Placed::is_backwards));
                        prop_assert!(!events.iter().any(|event| reel.keys.contains(&event.still)));
                    }
                    other => prop_assert!(false, "{:?}", other),
                },
                Err(other) => prop_assert!(false, "{:?}", other),
            }
        }
    }
}
