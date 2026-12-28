//! When everything in a Matroska file is on, and what of it a cut takes.

use std::ops::Range;
use std::time::Duration;

use media_matroska::{Block, Id, WriteError};

use crate::exact::Exact;
use crate::{Caveat, ErrorKind, Kind, Matroska, Track};

/// Most blocks to look at, which then take a gigabyte.
const MOST: usize = (1 << 30) / size_of::<Shown>();

/// Sound that may be missing at the start without a word. Most is stored in pieces that are shorter.
const UNHEARD: i64 = 50_000_000;

/// The blocks of a file. All times are in nanoseconds, as they are stored.
pub(super) struct Survey {
    lanes: Vec<Lane>,

    /// How many blocks there are.
    count: usize,

    /// Nanoseconds in a tick of the file.
    tick: i64,
}

/// The blocks of one track, in the order of the file.
struct Lane {
    kind: Kind,

    blocks: Vec<Shown>,

    /// How much sound the decoder drops at the start. Each block is heard this much before its time.
    delay: i64,

    /// Nanoseconds in a tick of the file.
    tick: i64,

    /// Whether some of its blocks have a time that is not known, because the track scales its own.
    is_scaled: bool,
}

/// When a block is on.
#[derive(Clone, Copy, Debug)]
pub(super) struct Shown {
    from: i64,

    /// [`i64::MAX`] if that is not known. It then goes on until the next.
    to: i64,

    key: bool,
}

/// What a cut takes of a file.
pub(super) struct Cut {
    /// When the new file starts.
    pub(super) from: i64,

    /// When it ends, or `None` if it goes on to the end.
    pub(super) to: Option<i64>,

    /// The same times counted from the start of the source, with the end filled in.
    pub(super) range: Range<Duration>,

    /// What it takes of each track of the source, if anything.
    pub(super) takes: Vec<Option<Take>>,

    pub(super) caveats: Vec<Caveat>,
}

/// What a cut takes of a track.
#[derive(Clone, Debug)]
pub(super) struct Take {
    kind: Kind,

    /// The first block that can be decoded.
    first: usize,

    /// One that starts before the cut and is still on then, although it may not say so itself.
    held: Option<usize>,

    /// What starts before this is not wanted, or can't be decoded.
    from: i64,

    to: Option<i64>,
}

/// How a track starts in a new file.
enum Start {
    /// As it plays in the source, or so much later.
    Late(i64),

    /// With something that can't be decoded on its own.
    Keyless,
}

impl Shown {
    /// `None` if its time is not known.
    pub(super) fn of(block: &Block) -> Option<Self> {
        let from = block.pts?;
        let to = block.length();
        let to = to.and_then(|length| from.checked_add_unsigned(length));
        Some(Self {
            from,
            to: to.unwrap_or(i64::MAX),
            key: block.key,
        })
    }

    /// When it ends, or when it starts if that is all that is known.
    const fn known_end(&self) -> i64 {
        if self.to == i64::MAX {
            self.from
        } else {
            self.to
        }
    }
}

impl Survey {
    /// Starts one of this file, whose tracks were found to be `tracks`.
    pub(super) fn new(stored: &Matroska, tracks: &[Track]) -> Self {
        let tick = stored.info.timestamp_scale.into();
        let lanes = stored.tracks.iter().zip(tracks);
        let lanes = lanes.map(|(stored, track)| Lane {
            kind: track.kind,
            blocks: Vec::new(),
            delay: i64::try_from(stored.timing.delay).unwrap_or(i64::MAX),
            tick,
            is_scaled: false,
        });
        Self {
            lanes: lanes.collect(),
            count: 0,
            tick,
        }
    }

    /// Takes note of the next block of the file.
    pub(super) fn add(&mut self, block: &Block) -> Result<(), ErrorKind> {
        let lane = self.lanes.get_mut(block.track as usize);
        // The file had fewer tracks when it was opened.
        let lane = lane.ok_or(ErrorKind::Changed)?;
        let Some(shown) = Shown::of(block) else {
            lane.is_scaled = true;
            return Ok(());
        };
        if self.count == MOST {
            return Err(ErrorKind::refused(None, WriteError::TooMany(Id::BLOCK)));
        }
        self.count += 1;
        lane.blocks.push(shown);
        Ok(())
    }

    /// Works out what to take of the tracks `kept`, given when to start and end. Both count from the first
    /// block of the source.
    pub(super) fn cut(
        &self,
        (from, to): (Duration, Option<Duration>),
        kept: &[u32],
    ) -> Result<Cut, ErrorKind> {
        let kept = kept
            .iter()
            .map(|&track| (track, &self.lanes[track as usize]));
        let kept: Vec<_> = kept.collect();
        if let Some(&(track, _)) = kept.iter().find(|(_, lane)| lane.is_scaled) {
            return Err(ErrorKind::refused(Some(track), WriteError::ScaledTrack));
        }
        let all = self.lanes.iter().flat_map(|lane| &lane.blocks);
        let zero = all.map(|shown| shown.from).min();
        let zero = zero.ok_or(ErrorKind::NoFrames)?;

        let blocks = || kept.iter().flat_map(|(_, lane)| &lane.blocks);
        let last = blocks().map(|shown| shown.from).max().unwrap_or(zero);
        let end = blocks().map(Shown::known_end).max().unwrap_or(zero);
        let is_past = |time: i64| time >= end && time > last;
        let asked = self.point(zero, from)?;
        let asked_to = to.map(|to| self.point(zero, to)).transpose()?;
        let asked_to = asked_to.filter(|&to| !is_past(to));
        if is_past(asked) || asked_to.is_some_and(|to| to <= asked) {
            return Err(ErrorKind::NothingPlays);
        }

        let (video, others): (Vec<_>, Vec<_>) =
            kept.iter().partition(|(_, lane)| lane.kind == Kind::Video);
        // The first picture that is on then says how much earlier the new file has to start.
        let starts = video.iter().find_map(|(_, lane)| lane.start(asked));
        let mut cut = Cut {
            from: starts.unwrap_or(asked),
            to: asked_to,
            range: Duration::ZERO..Duration::ZERO,
            takes: vec![None; self.lanes.len()],
            caveats: Vec::new(),
        };
        for (track, lane) in video {
            cut.take(track, lane);
        }
        // Whatever is with the last pictures is taken too.
        if let Some(to) = asked_to {
            let ends = cut.takes.iter().flatten().filter_map(|take| take.to);
            cut.to = Some(ends.fold(to, i64::max)).filter(|&to| !is_past(to));
        }
        for (track, lane) in others {
            cut.take(track, lane);
        }
        if cut.takes.iter().all(Option::is_none) {
            return Err(ErrorKind::NothingStarts);
        }

        let ends = cut.to.unwrap_or(end);
        cut.range = Self::between(zero, cut.from)..Self::between(zero, ends);
        let before = Self::between(cut.from, asked);
        let after = asked_to.map_or(Duration::ZERO, |to| Self::between(to, ends));
        if before + after > Duration::ZERO {
            cut.caveats.insert(0, Caveat::Wider { before, after });
        }
        Ok(cut)
    }

    /// From one time to a later one, or zero if it is earlier.
    fn between(from: i64, to: i64) -> Duration {
        let apart = i128::from(to) - i128::from(from);
        Duration::from_nanos(u64::try_from(apart).unwrap_or(0))
    }

    /// Where a cut at `time` is made: at the picture that was meant, or else at the nearest tick.
    fn point(&self, zero: i64, time: Duration) -> Result<i64, ErrorKind> {
        // Nothing is left out before the start, however close the next picture is.
        if time.is_zero() {
            return Ok(zero);
        }
        self.near(zero, time).ok_or(ErrorKind::TimeRange)
    }

    fn near(&self, zero: i64, time: Duration) -> Option<i64> {
        let time = i64::try_from(time.as_nanos()).ok()?;
        let exact = zero.checked_add(time)?;
        let earliest = exact.saturating_sub_unsigned(Exact::BEFORE.subsec_nanos().into());
        let latest = exact.saturating_add_unsigned(Exact::AFTER.subsec_nanos().into());
        // It is the same whichever tracks are kept, so that files cut from one source fit together.
        let lead = self.lanes.iter().find(|lane| lane.kind == Kind::Video);
        let pictures = lead.into_iter().flat_map(|lane| &lane.blocks);
        let starts = pictures.map(|shown| shown.from);
        let close = starts.filter(|start| (earliest..latest).contains(start));
        let ticks = time.checked_add(self.tick / 2)? / self.tick;
        let nearest = zero.checked_add(ticks.checked_mul(self.tick)?);
        close.min_by_key(|start| start.abs_diff(exact)).or(nearest)
    }
}

impl Lane {
    /// The block that started last by `time`, and of several the last that is stored.
    fn latest_by(&self, time: i64) -> Option<usize> {
        let blocks = self.blocks.iter().enumerate();
        let begun = blocks.filter(|(_, shown)| shown.from <= time);
        begun.max_by_key(|(_, shown)| shown.from).map(|(at, _)| at)
    }

    /// The same of a picture that is still on. The last one is over when it says so; any other stays until
    /// the next.
    fn picture_at(&self, time: i64) -> Option<usize> {
        let at = self.latest_by(time)?;
        let is_last = || self.blocks.iter().all(|shown| shown.from <= time);
        (self.blocks[at].to > time || !is_last()).then_some(at)
    }

    /// The keyframe to start with for the picture `at`.
    fn keyframe_for(&self, at: usize) -> Option<usize> {
        let blocks = self.blocks[..=at].iter().enumerate();
        // Those that are shown later are not what it depends on.
        let keys = blocks.filter(|(_, shown)| shown.key && shown.from <= self.blocks[at].from);
        keys.max_by_key(|(_, shown)| shown.from).map(|(at, _)| at)
    }

    /// When a new file has to start to show the picture that is on at `time`, if there is one.
    fn start(&self, time: i64) -> Option<i64> {
        let at = self.picture_at(time)?;
        match self.keyframe_for(at) {
            // It is all that is needed, and can be stored as starting later.
            Some(key) if key == at => Some(time),
            Some(key) => Some(self.blocks[key].from),
            None => self.blocks.iter().map(|shown| shown.from).min(),
        }
    }

    /// What to take from `from` until `to`, or until a little later if pictures before `to` depend on others
    /// after it.
    fn take(&self, from: i64, to: Option<i64>) -> (Take, Start) {
        let mut take = Take {
            kind: self.kind,
            first: 0,
            held: None,
            from,
            to: None,
        };
        let start = match self.kind {
            Kind::Video => {
                let start = self.start_video(&mut take);
                take.to = to.map(|to| self.last_picture(&take, to));
                start
            }
            Kind::Subtitle => {
                take.to = to;
                let on = self.latest_by(from);
                // If it says when it ends, that settles it.
                let is_held = |&at: &usize| self.blocks[at].to == i64::MAX && self.blocks[at].key;
                take.held = on.filter(is_held);
                Start::Late(0)
            }
            _ => {
                // The block that starts at `from` is heard from there on, because the delay is dropped. The
                // last sound before `to` is in one that starts later.
                take.to = to.map(|to| to.saturating_add(self.delay));
                Start::Late(self.unheard(from))
            }
        };
        (take, start)
    }

    fn start_video(&self, take: &mut Take) -> Start {
        let Some(at) = self.picture_at(take.from) else {
            // It starts later, or not at all.
            let is_key = self.blocks.first().is_none_or(|shown| shown.key);
            return if is_key {
                Start::Late(0)
            } else {
                Start::Keyless
            };
        };
        let key = self.keyframe_for(at);
        if key == Some(at) {
            take.first = at;
            take.held = Some(at);
            return Start::Late(0);
        }
        // Another track decided when to start, so it has to wait for the next keyframe.
        let blocks = self.blocks.iter().enumerate();
        let later = blocks.filter(|(_, shown)| shown.key && shown.from >= take.from);
        let next = later.min_by_key(|(_, shown)| shown.from);
        if key.is_none() {
            return Start::Keyless;
        }
        let Some((next, shown)) = next else {
            // Nothing of it could be decoded.
            take.first = self.blocks.len();
            return Start::Late(0);
        };
        let late = shown.from.saturating_sub(take.from);
        take.first = next;
        take.from = shown.from;
        Start::Late(late)
    }

    /// When the first picture starts that nothing before `to` depends on, or the last one ends. A picture may
    /// depend on any that is stored before it. `take` has no end yet.
    fn last_picture(&self, take: &Take, to: i64) -> i64 {
        let blocks = self.blocks.iter().enumerate();
        let taken = blocks.filter(|&(at, shown)| take.times(at, shown).is_some());
        let starts: Vec<_> = taken.map(|(_, shown)| shown.from).collect();
        let Some(last) = starts.iter().rposition(|&start| start < to) else {
            return to;
        };
        // From each on, when the first starts that is not stored before.
        let mut next = i64::MAX;
        let mut later = Vec::with_capacity(starts.len());
        for &start in starts.iter().rev() {
            later.push(next);
            next = next.min(start);
        }
        later.reverse();
        let mut latest = i64::MIN;
        for (at, (&start, &next)) in starts.iter().zip(&later).enumerate() {
            latest = latest.max(start);
            if at < last || latest >= next {
                continue;
            }
            if latest < to {
                return to;
            }
            if next < i64::MAX {
                return next;
            }
        }
        let end = self.blocks.iter().map(Shown::known_end).max();
        end.unwrap_or(to).max(latest.saturating_add(self.tick))
    }

    /// How much is missing at `from` of a block that starts before and is still on, if it says so.
    fn unheard(&self, from: i64) -> i64 {
        let starts = self.blocks.iter().map(|shown| shown.from);
        let next = starts.filter(|&start| start >= from).min();
        let before = self.blocks.iter().filter(|shown| shown.from < from);
        let before = before.max_by_key(|shown| shown.from);
        // There may be silence after one that does not say when it ends.
        let before = before.filter(|shown| shown.to < i64::MAX);
        let ends = before.map_or(from, |shown| shown.to.min(next.unwrap_or(i64::MAX)));
        ends.saturating_sub(from).max(0)
    }
}

impl Cut {
    /// Takes what there is of a track.
    fn take(&mut self, track: u32, lane: &Lane) {
        let (take, start) = lane.take(self.from, self.to);
        let mut blocks = lane.blocks.iter().enumerate();
        if !blocks.any(|(at, shown)| take.times(at, shown).is_some()) {
            self.caveats.push(Caveat::LeftOut { track });
            return;
        }
        let least = if lane.kind == Kind::Video { 0 } else { UNHEARD };
        match start {
            Start::Late(by) if by > least => {
                let by = Duration::from_nanos(by.unsigned_abs());
                self.caveats.push(Caveat::StartsLate { track, by });
            }
            Start::Late(_) => {}
            Start::Keyless => self.caveats.push(Caveat::NoKeyframe { track }),
        }
        self.takes[track as usize] = Some(take);
    }
}

impl Take {
    /// When the block with this index in its track is on in the source, as far as the cut has it. `None` if it
    /// does not. The end is [`i64::MAX`] if it is not known.
    pub(super) fn times(&self, at: usize, shown: &Shown) -> Option<Range<i64>> {
        let is_on = match self.kind {
            _ if self.held == Some(at) => true,
            // Text can be shown for a part of its time.
            Kind::Subtitle if shown.to != i64::MAX => {
                shown.to > self.from || shown.from >= self.from
            }
            _ => shown.from >= self.from,
        };
        let is_taken = is_on && at >= self.first && self.to.is_none_or(|to| shown.from < to);
        if !is_taken {
            return None;
        }
        let from = shown.from.max(self.from);
        let to = match self.kind {
            // One that was over by then stays on until the next.
            Kind::Video | Kind::Subtitle if shown.from < from && shown.to <= from => i64::MAX,
            Kind::Video | Kind::Subtitle => shown.to.min(self.to.unwrap_or(i64::MAX)),
            // Sound is taken in whole blocks.
            _ => shown.to,
        };
        Some(from..to)
    }
}
