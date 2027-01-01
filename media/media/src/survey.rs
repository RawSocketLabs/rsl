//! When everything in a Matroska file is on, and what of it a cut takes. An MP4 file can be looked at as the
//! Matroska file it would become.

use std::ops::Range;
use std::time::Duration;

use media_matroska::{Block, Id, WriteError};

use media_types::Packing;

use crate::exact::Exact;
use crate::hevc::Headers;
use crate::input::Input;
use crate::{Caveat, ErrorKind, Kind, Matroska, Track};

/// Most blocks to look at, which then take a gigabyte.
pub(crate) const MOST: usize = (1 << 30) / size_of::<Shown>();

/// Sound that may be missing at the start without a word. Most is stored in pieces that are shorter.
const UNHEARD: i64 = 50_000_000;

/// The blocks of a file. All times are in nanoseconds, as they are stored.
pub(crate) struct Survey {
    lanes: Vec<Lane>,

    /// How many blocks there are.
    count: usize,

    /// Nanoseconds in a tick of the file.
    tick: i64,
}

/// The blocks of one track, in the order of the file.
pub(crate) struct Lane {
    kind: Kind,

    blocks: Vec<Shown>,

    /// HEVC can store pictures without output, even after the final visible one.
    hevc: bool,

    /// A lace whose first frame is hidden starts displaying later.
    late: Vec<(usize, i64)>,

    /// The first frame and duration per frame of each lace inspected
    /// separately, in the same order as the blocks.
    laces: Vec<(usize, u64)>,

    /// How much sound the decoder drops at the start. Each block is heard this much before its time.
    delay: i64,

    /// Nanoseconds in a tick of the file.
    tick: i64,

    /// Whether some of its blocks have a time that is not known, because the track scales its own.
    is_scaled: bool,

    /// When it plays. What is on before or after is only there because other blocks need it. A Matroska file
    /// can't say that, so there it is always.
    window: Range<i64>,
}

/// The time to take of a file. All times are in nanoseconds, as they are stored.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Span {
    /// When the source starts, which is what everyone counts from.
    pub(crate) zero: i64,

    pub(crate) from: i64,

    /// `None` for all there is.
    pub(crate) to: Option<i64>,
}

/// When a block is on.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shown {
    pub(crate) from: i64,

    /// [`i64::MAX`] if that is not known. It then goes on until the next.
    pub(crate) to: i64,

    pub(crate) key: bool,

    /// No frame in this block can be displayed. Keep its index for copying.
    pub(crate) suppressed: bool,
}

/// What a cut takes of a file.
pub(crate) struct Cut {
    /// When the new file starts.
    pub(crate) from: i64,

    /// When it ends, or `None` if it goes on to the end.
    pub(crate) to: Option<i64>,

    /// The same times counted from the start of the source, with the end filled in.
    pub(crate) range: Range<Duration>,

    /// What it takes of each track of the source, if anything.
    pub(crate) takes: Vec<Option<Take>>,

    pub(crate) caveats: Vec<Caveat>,
}

/// What a cut takes of a track.
#[derive(Clone, Debug)]
pub(crate) struct Take {
    kind: Kind,

    /// The first block that can be decoded.
    first: usize,

    /// One that starts before the cut and is still on then, although it may not say so itself.
    held: Option<usize>,

    /// Last required HEVC block in decoding order. Trailing suppressed
    /// pictures may belong to an access point beyond the cut.
    through: Option<usize>,

    /// Decode-only frames between the first sync and the last required
    /// block. Their original timestamps can fall outside the display edit.
    hidden: Vec<usize>,

    /// First visible timestamps of laces that start with hidden frames.
    late: Vec<(usize, i64)>,

    /// The first frame and duration per frame of each lace inspected
    /// separately, in the same order as the blocks.
    laces: Vec<(usize, u64)>,

    /// Last visible HEVC picture in presentation order and how late it
    /// stays on. A skipped picture cannot replace it.
    pub(crate) last: Option<(usize, i64)>,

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
    pub(crate) const fn new(time: Range<i64>, key: bool, visible: bool) -> Self {
        Self {
            from: time.start,
            to: time.end,
            key,
            suppressed: !visible,
        }
    }

    /// Lets each of these pictures stay until the next is shown. They are in decode order. The last stays until
    /// all of them were to end.
    pub(crate) fn last_until_next(pictures: &mut [Self]) {
        let end = pictures.iter().map(|shown| shown.to).max();
        let mut order: Vec<_> = (0..pictures.len())
            .filter(|&at| !pictures[at].suppressed)
            .collect();
        order.sort_by_key(|&at| pictures[at].from);
        if let Some((&last, end)) = order.last().zip(end) {
            pictures[last].to = end;
        }
        for pair in order.windows(2) {
            pictures[pair[0]].to = pictures[pair[1]].from;
        }
    }

    /// `None` if its time is not known.
    pub(crate) fn of(block: &Block) -> Option<Self> {
        let from = block.pts?;
        let to = block.length();
        let to = to.and_then(|length| from.checked_add_unsigned(length));
        Some(Self {
            from,
            to: to.unwrap_or(i64::MAX),
            key: block.key,
            suppressed: false,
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
    pub(crate) fn new(stored: &Matroska, tracks: &[Track]) -> Self {
        let tick = stored.info.timestamp_scale.into();
        let lanes = stored.tracks.iter().zip(tracks);
        let lanes = lanes.map(|(stored, track)| Lane {
            kind: track.kind,
            blocks: Vec::new(),
            hevc: stored.codec == "V_MPEGH/ISO/HEVC",
            late: Vec::new(),
            laces: Vec::new(),
            delay: i64::try_from(stored.timing.delay).unwrap_or(i64::MAX),
            tick,
            is_scaled: false,
            window: i64::MIN..i64::MAX,
        });
        Self {
            lanes: lanes.collect(),
            count: 0,
            tick,
        }
    }

    /// One of these tracks.
    pub(crate) const fn of(lanes: Vec<Lane>, tick: i64) -> Self {
        Self {
            lanes,
            count: 0,
            tick,
        }
    }

    /// When this block of a track is on.
    pub(crate) fn shown(&self, track: u32, at: usize) -> Option<&Shown> {
        self.lanes.get(track as usize)?.blocks.get(at)
    }

    /// Inspect every packet, including hidden frames and parameter sets
    /// after the first visible frame. A timed lace can be cut inside.
    pub(crate) fn add_hevc(
        &mut self,
        block: &mut Block,
        headers: &mut Headers,
        input: &mut Input<'_>,
        packing: &Packing,
    ) -> Result<(), ErrorKind> {
        let step = Self::step(block);
        let mut first = None;
        let mut key = block.key;
        for (i, packet) in block.packets().enumerate() {
            let range = packet.payload.ranges().next().unwrap_or_default();
            let facts = headers.inspect(input, range, packing)?;
            if let Some(step) = step {
                let access = i == 0 || matches!(facts.slice, Some(16..=21));
                let key = block.key && access && !facts.needs_earlier;
                let pts = packet.pts.ok_or(ErrorKind::TimeRange)?;
                let end = pts.checked_add_unsigned(step).ok_or(ErrorKind::TimeRange)?;
                let shown = Shown::new(pts..end, key, !facts.suppressed);
                self.frame(block.track, i == 0, step, shown)?;
                continue;
            }
            if i == 0 && facts.needs_earlier {
                key = false;
            }
            if !block.invisible && !facts.suppressed {
                first = first.or(packet.pts).or(block.pts);
            }
        }
        if step.is_none() {
            block.key = key;
            self.add(block, first)?;
        }
        Ok(())
    }

    /// `DefaultDuration` is in nanoseconds, even when block timestamps
    /// use coarser ticks. Select frames before checking output timestamps.
    fn step(block: &Block) -> Option<u64> {
        if block.element.id != Id::SIMPLE_BLOCK || block.invisible || block.discardable {
            return None;
        }
        let second = block.packets().nth(1)?.pts?;
        let step = second.checked_sub(block.pts?)?;
        (step > 0).then_some(step.unsigned_abs())
    }

    /// Count each frame of this lace separately on both passes.
    fn frame(&mut self, track: u32, first: bool, step: u64, shown: Shown) -> Result<(), ErrorKind> {
        let lane = self
            .lanes
            .get_mut(track as usize)
            .ok_or(ErrorKind::Changed)?;
        if self.count == MOST {
            return Err(ErrorKind::refused(None, WriteError::TooMany(Id::BLOCK)));
        }
        self.count += 1;
        if first {
            lane.laces.push((lane.blocks.len(), step));
        }
        lane.blocks.push(shown);
        Ok(())
    }

    /// Records one entry per block, even if it has no displayable frame.
    pub(crate) fn add(&mut self, block: &Block, first: Option<i64>) -> Result<(), ErrorKind> {
        let lane = self.lanes.get_mut(block.track as usize);
        // The file had fewer tracks when it was opened.
        let lane = lane.ok_or(ErrorKind::Changed)?;
        let Some(mut shown) = Shown::of(block) else {
            lane.is_scaled = true;
            return Ok(());
        };
        if self.count == MOST {
            return Err(ErrorKind::refused(None, WriteError::TooMany(Id::BLOCK)));
        }
        self.count += 1;
        if let Some(first) = first {
            if first != shown.from {
                lane.late.push((lane.blocks.len(), first));
            }
            shown.from = first;
        } else {
            shown.suppressed = true;
        }
        lane.blocks.push(shown);
        Ok(())
    }

    /// Works out what to take of the tracks `kept`, given when to start and end. Both count from the first
    /// displayable block of the source.
    pub(crate) fn cut(
        self,
        (from, to): (Duration, Option<Duration>),
        kept: &[u32],
    ) -> Result<Cut, ErrorKind> {
        let mut scaled = kept
            .iter()
            .filter(|&&track| self.lanes[track as usize].is_scaled);
        if let Some(&track) = scaled.next() {
            return Err(ErrorKind::refused(Some(track), WriteError::ScaledTrack));
        }
        let all = self.lanes.iter().flat_map(Lane::visible);
        let zero = all.map(|shown| shown.from).min();
        let zero = zero.ok_or(ErrorKind::NoFrames)?;
        let span = Span {
            zero,
            from: self.point(zero, from)?,
            to: to.map(|to| self.point(zero, to)).transpose()?,
        };
        let mut cut = self.take(span, kept)?;
        for (take, lane) in cut.takes.iter_mut().zip(self.lanes) {
            if let Some(take) = take {
                take.late = lane.late;
                take.laces = lane.laces;
            }
        }
        Ok(cut)
    }

    /// The same, given exactly where to start and end.
    pub(crate) fn take(&self, span: Span, kept: &[u32]) -> Result<Cut, ErrorKind> {
        let Span {
            zero, from: asked, ..
        } = span;
        let kept = kept
            .iter()
            .map(|&track| (track, &self.lanes[track as usize]));
        let kept: Vec<_> = kept.collect();
        let lanes = || kept.iter().map(|(_, lane)| lane);
        let last = lanes().filter_map(|lane| lane.last_start()).max();
        let last = last.unwrap_or(zero);
        let end = lanes().filter_map(|lane| lane.end()).max().unwrap_or(zero);
        let is_past = |time: i64| time >= end && time > last;
        let asked_to = span.to.filter(|&to| !is_past(to));
        if is_past(asked) || asked_to.is_some_and(|to| to <= asked) {
            return Err(ErrorKind::NothingPlays);
        }

        let (video, others): (Vec<_>, Vec<_>) =
            kept.iter().partition(|(_, lane)| lane.kind == Kind::Video);
        // The first picture that is on then says how much earlier the new file has to start.
        let mut on = video.iter().filter(|(_, lane)| lane.window.start <= asked);
        let first = on.find_map(|(_, lane)| Some((lane.start(asked)?, lane.window.start)));
        // If none is on, the first that comes later may still need others from before.
        let is_in = |start: i64| start > asked && asked_to.is_none_or(|to| start < to);
        let mut later = video.iter().filter(|(_, lane)| is_in(lane.window.start));
        let first = first.or_else(|| {
            let start = later.find_map(|(_, lane)| lane.start(lane.window.start));
            Some((start.filter(|&start| start < asked)?, asked))
        });
        let (from, plays) = first.unwrap_or((asked, asked));
        let mut cut = Cut {
            from,
            to: asked_to,
            range: Duration::ZERO..Duration::ZERO,
            takes: vec![None; self.lanes.len()],
            caveats: Vec::new(),
        };
        let mut extra = 0;
        for (track, lane) in video {
            cut.take(track, lane, plays);
            let to = cut.takes[track as usize].as_ref().and_then(|take| take.to);
            extra = extra.max(to.map_or(0, |to| to.saturating_sub(lane.window.end)));
        }
        // Whatever is with the last pictures is taken too.
        if let Some(to) = asked_to {
            let ends = cut.takes.iter().flatten().filter_map(|take| take.to);
            cut.to = Some(ends.fold(to, i64::max)).filter(|&to| !is_past(to));
        }
        for (track, lane) in others {
            cut.take(track, lane, plays);
        }
        if cut.takes.iter().all(Option::is_none) {
            return Err(ErrorKind::NothingStarts);
        }

        let ends = cut.to.unwrap_or(end);
        cut.range = Self::between(zero, cut.from)..Self::between(zero, ends);
        let before = Self::between(cut.from, asked);
        let after = asked_to.map_or(Duration::ZERO, |to| Self::between(to, ends));
        // It may only be longer than the source shows its pictures.
        let after = after.max(Self::between(0, extra));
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
        let pictures = lead.into_iter().flat_map(Lane::visible);
        let starts = pictures.map(|shown| shown.from);
        let close = starts.filter(|start| (earliest..latest).contains(start));
        let ticks = time.checked_add(self.tick / 2)? / self.tick;
        let nearest = zero.checked_add(ticks.checked_mul(self.tick)?);
        close.min_by_key(|start| start.abs_diff(exact)).or(nearest)
    }
}

impl Lane {
    /// One whose blocks are all known, and which plays in `window`.
    pub(crate) fn new(
        kind: Kind,
        blocks: Vec<Shown>,
        delay: i64,
        tick: i64,
        window: Range<i64>,
    ) -> Self {
        Self {
            kind,
            hevc: blocks.iter().any(|shown| shown.suppressed),
            late: Vec::new(),
            laces: Vec::new(),
            blocks,
            delay,
            tick,
            is_scaled: false,
            window,
        }
    }

    /// One of a track that is not taken.
    pub(crate) fn empty() -> Self {
        Self::new(Kind::Other, Vec::new(), 0, 1, i64::MIN..i64::MAX)
    }

    fn visible(&self) -> impl Iterator<Item = &Shown> {
        self.blocks.iter().filter(|shown| !shown.suppressed)
    }

    /// When the last block starts that plays.
    fn last_start(&self) -> Option<i64> {
        let starts = self.visible().map(|shown| shown.from);
        starts.filter(|&start| start < self.window.end).max()
    }

    /// When it ends, as far as that is known.
    fn end(&self) -> Option<i64> {
        let mut end = self.visible().map(Shown::known_end).max()?;
        if self.hevc {
            // A final decode-only picture still occupies part of the
            // track. Keep displaying the last visible picture over it.
            end = self
                .blocks
                .iter()
                .filter(|shown| shown.to != i64::MAX)
                .fold(end, |end, shown| end.max(shown.to));
            let last = self.visible().max_by_key(|shown| shown.from)?;
            if last.to == i64::MAX {
                // Match the duration inferred for an MP4 edit and a seek.
                let earlier = self
                    .visible()
                    .map(|shown| shown.from)
                    .filter(|&at| at < last.from);
                let step = earlier
                    .max()
                    .map_or(self.tick.unsigned_abs(), |at| last.from.abs_diff(at));
                end = end.max(last.from.saturating_add_unsigned(step));
            }
        }
        Some(end.min(self.window.end))
    }

    /// When a cut from `from` until `to` starts and ends in this track. `plays` is when the track starts to play
    /// that decided where the cut does.
    fn within(&self, from: i64, to: Option<i64>, plays: i64) -> (i64, Option<i64>) {
        let window = &self.window;

        // A video starting at the same edit boundary may need less
        // preroll than the one that determined the cut. Do not expose an
        // earlier picture when a keyframe can start at its own boundary.
        let starts_together =
            self.kind == Kind::Video && window.start == plays && from < window.start;
        let from = if window.start <= plays && !starts_together {
            from
        } else {
            // Pictures that others need can't be hidden, but without them there may be nothing to see.
            let is_video = self.kind == Kind::Video;
            let needed = is_video.then(|| self.start(window.start)).flatten();
            let needed = needed.filter(|&start| start >= from);
            needed.unwrap_or(from.max(window.start))
        };
        let to = to.filter(|&to| to < window.end);
        // Sound has no blocks that start after that.
        let ends = (self.kind != Kind::Audio && window.end < i64::MAX).then_some(window.end);
        (from, to.or(ends))
    }

    /// The block that started last by `time`, and of several the last that is stored.
    fn latest_by(&self, time: i64) -> Option<usize> {
        let blocks = self.blocks.iter().enumerate();
        let begun = blocks.filter(|(_, shown)| !shown.suppressed && shown.from <= time);
        begun.max_by_key(|(_, shown)| shown.from).map(|(at, _)| at)
    }

    /// The same of a picture that is still on. The last one is over when it says so, but is on when it starts
    /// however short it is. Any other stays until the next.
    fn picture_at(&self, time: i64) -> Option<usize> {
        let at = self.latest_by(time)?;
        let is_last = || self.visible().all(|shown| shown.from <= time);
        let shown = &self.blocks[at];
        let is_on = shown.to > time
            || shown.from == time
            || !is_last()
            || (self.hevc && self.end().is_some_and(|end| time < end));
        (is_on && time < self.window.end).then_some(at)
    }

    /// The keyframe to start with for the picture `at`.
    fn keyframe_for(&self, at: usize) -> Option<usize> {
        let blocks = self.blocks[..=at].iter().enumerate();
        // Those that are shown later are not what it depends on.
        let keys = blocks.filter(|(_, shown)| {
            !shown.suppressed && shown.key && shown.from <= self.blocks[at].from
        });
        keys.max_by_key(|(_, shown)| shown.from).map(|(at, _)| at)
    }

    /// When a new file has to start to show the picture that is on at `time`, if there is one.
    fn start(&self, time: i64) -> Option<i64> {
        let at = self.picture_at(time)?;
        match self.keyframe_for(at) {
            // It is all that is needed, and can be stored as starting later.
            Some(key) if key == at => Some(time),
            // The same if it is on when the track starts to play.
            Some(key) if self.picture_at(self.window.start) == Some(key) => {
                Some(self.blocks[key].from.max(self.window.start))
            }
            Some(key) => Some(self.blocks[key].from),
            None => self.visible().map(|shown| shown.from).min(),
        }
    }

    /// What to take from `from` until `to`, or until a little later if pictures before `to` depend on others
    /// after it.
    fn take(&self, from: i64, to: Option<i64>) -> (Take, Start) {
        let mut take = Take {
            kind: self.kind,
            first: 0,
            held: None,
            through: None,
            hidden: Vec::new(),
            late: Vec::new(),
            laces: Vec::new(),
            last: None,
            from,
            to: None,
        };
        let start = match self.kind {
            Kind::Video => {
                let start = self.start_video(&mut take);
                take.to = to.map(|to| self.last_picture(&take, to));
                if self.hevc {
                    self.finish_video(&mut take);
                }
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

    /// End the decode sequence and the presentation separately. For
    /// example, cutting before a BLA also removes its earlier-dated RASL.
    fn finish_video(&self, take: &mut Take) {
        let Some(end) = self.end() else { return };
        let until = take.to.unwrap_or(end).min(end);
        let mut latest = None;
        let mut through = None;
        for (at, shown) in self.blocks.iter().enumerate() {
            if !shown.suppressed && take.times(at, shown).is_some() {
                if latest.is_none_or(|(_, pts)| pts <= shown.from) {
                    latest = Some((at, shown.from));
                }
                through = Some(at);
            }
        }
        // With no end cut, a trailing output-disabled access point can
        // still discard pictures waiting in the decoder. Preserve it.
        if take.to.is_none() && through.is_some() {
            through = self.blocks.len().checked_sub(1);
        }
        take.through = through;
        if let Some(last) = through {
            take.hidden = (take.first..=last)
                .filter(|&at| self.blocks[at].suppressed)
                .collect();
        }
        take.last = latest
            .filter(|&(_, pts)| pts < until)
            .map(|(at, _)| (at, until));
    }

    fn start_video(&self, take: &mut Take) -> Start {
        // If nothing is before, nothing has to be left out.
        let is_first = self.visible().all(|shown| shown.from >= take.from);
        let on = self.picture_at(take.from).filter(|_| !is_first);
        let Some(at) = on else {
            // It starts then or later, or not at all.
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
        let later =
            blocks.filter(|(_, shown)| !shown.suppressed && shown.key && shown.from >= take.from);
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
        let taken =
            blocks.filter(|&(at, shown)| !shown.suppressed && take.times(at, shown).is_some());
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
        let (mut latest, mut end) = (i64::MIN, None);
        for (at, (&start, &next)) in starts.iter().zip(&later).enumerate() {
            latest = latest.max(start);
            if at < last || latest >= next {
                continue;
            }
            if latest < to {
                return to;
            }
            if next < i64::MAX {
                end = Some(next);
                break;
            }
        }
        // Those that are over by the end of the track are not needed, but the last one here is.
        let end = end.or_else(|| self.end());
        let end = end.unwrap_or(to).min(self.window.end);
        end.max(latest.saturating_add(self.tick))
    }

    /// How much is missing at `from` of a block that starts before and is still on, if it says so.
    fn unheard(&self, from: i64) -> i64 {
        let starts = self.visible().map(|shown| shown.from);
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
    /// Takes what there is of a track. `plays` is when the one starts to play that decided where the cut starts.
    fn take(&mut self, track: u32, lane: &Lane, plays: i64) {
        // What is stored before it plays is only there for later pictures.
        if self.to.is_some_and(|to| to <= lane.window.start) {
            self.caveats.push(Caveat::LeftOut { track });
            return;
        }
        let (from, to) = lane.within(self.from, self.to, plays);
        let (take, start) = lane.take(from, to);
        let mut blocks = lane.blocks.iter().enumerate();
        if !blocks.any(|(at, shown)| !shown.suppressed && take.times(at, shown).is_some()) {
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
        let early = Survey::between(take.from, lane.window.start);
        if lane.window.start > plays && early > Duration::ZERO {
            self.caveats.push(Caveat::StartsEarly { track, by: early });
        }
        self.takes[track as usize] = Some(take);
    }
}

impl Take {
    /// How far apart to put the packets if the block at this place was surveyed as separate frames.
    pub(crate) fn lace(&self, at: usize) -> Option<u64> {
        let i = self
            .laces
            .binary_search_by_key(&at, |&(start, _)| start)
            .ok()?;
        Some(self.laces[i].1)
    }

    /// Copy an intact lace as a block. Its frame duration need not be
    /// expressible in ticks when only the first timestamp is stored.
    pub(crate) fn whole_lace(&self, at: usize, block: &Block, step: u64) -> bool {
        block.packets().enumerate().all(|(i, packet)| {
            let Some(start) = packet.pts else {
                return false;
            };
            let Some(end) = start.checked_add_unsigned(step) else {
                return false;
            };
            self.times(at + i, &Shown::new(start..end, packet.key, true)) == Some(start..end)
        })
    }

    /// Whether the cut keeps a block only for decoding.
    pub(crate) fn hidden(&self, at: usize) -> bool {
        self.hidden.binary_search(&at).is_ok()
    }

    /// A copied lace keeps the delay between the block timestamp
    /// and its first visible frame. Choose by the latter, store the former.
    pub(crate) fn block_times(&self, at: usize, mut block: Shown) -> Option<Range<i64>> {
        let original = block.from;
        if let Ok(i) = self.late.binary_search_by_key(&at, |&(index, _)| index) {
            block.from = self.late[i].1;
        }
        let mut times = self.times(at, &block)?;
        times.start = times
            .start
            .checked_sub_unsigned(block.from.abs_diff(original))?;
        Some(times)
    }

    /// When the block with this index in its track is on in the source, as far as the cut has it. `None` if it
    /// does not. The end is [`i64::MAX`] if it is not known.
    pub(crate) fn times(&self, at: usize, shown: &Shown) -> Option<Range<i64>> {
        if self.hidden(at) {
            return Some(shown.from..shown.to);
        }
        let is_on = match self.kind {
            _ if self.held == Some(at) => true,
            // Text can be shown for a part of its time.
            Kind::Subtitle if shown.to != i64::MAX => {
                shown.to > self.from || shown.from >= self.from
            }
            _ => shown.from >= self.from,
        };
        let is_taken = is_on && at >= self.first && self.to.is_none_or(|to| shown.from < to);
        if !is_taken || self.through.is_some_and(|last| at > last) {
            return None;
        }
        let from = shown.from.max(self.from);
        if let Some((last, until)) = self.last
            && at == last
            && from < until
        {
            return Some(from..until);
        }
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
