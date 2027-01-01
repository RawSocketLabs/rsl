//! Presentation times of the pictures that will be encoded.

use std::ops::Range;
use std::time::Duration;

use media_types::{Clock, Edit, Span};

use crate::exact::Exact;
use crate::splice::lane::{Lane, Plain};
use crate::splice::{Cut, Splice};
use crate::{Container, ErrorKind, Hidden, Refusal};

/// Timing on the output track, in presentation order. The decoder tags pictures
/// by input packet number so B pictures can be matched when they are released.
pub(super) struct Timeline {
    /// Initial wait relative to the selection, before the first video sample.
    pub(super) delay: Exact,

    /// Clock for the new track.
    pub(super) clock: Clock,

    /// Display order after the edit and any user cut.
    pub(super) pictures: Vec<Slot>,

    /// Uncut first interval when an MP4 edit can shorten it on playback.
    original_first: Option<u32>,

    /// Ticks retained in the coded first interval if the cut exceeds the level.
    extra: u32,

    /// Input packets required to yield a picture for this selection.
    selected: Vec<bool>,

    /// The time taken from the source, when a range was requested.
    pub(super) range: Option<Range<Duration>>,

    /// Whether the selection reached the end of the source track.
    pub(super) to_end: bool,
}

/// One picture on the new timeline.
#[derive(Clone, Copy)]
pub(super) struct Slot {
    pub(super) packet: usize,
    pub(super) at: i64,
    pub(super) duration: u32,
}

impl Slot {
    /// Round the end on the same clock as the previous boundary.
    fn until(
        packet: usize,
        at: i64,
        end: Exact,
        zero: Exact,
        clock: Clock,
    ) -> Result<Self, ErrorKind> {
        let duration = end
            .minus(zero)
            .and_then(|t| t.ticks_of(clock))
            .and_then(|until| until.checked_sub(at))
            .and_then(|d| u32::try_from(d).ok())
            .filter(|&d| d > 0)
            .ok_or(ErrorKind::TimeRange)?;
        Ok(Self {
            packet,
            at,
            duration,
        })
    }
}

impl Timeline {
    /// Bound all three tables together, even when every packet is visible.
    const LIMIT: usize =
        (1 << 28) / (size_of::<(i64, usize)>() + size_of::<Slot>() + size_of::<bool>());

    /// Apply the source edit before cutting. Only one interval at normal speed
    /// is supported. A picture already on screen at the cut is shortened.
    pub(super) fn new(
        splice: &Splice<'_>,
        track: u32,
        cut: Option<Cut>,
        to: Container,
    ) -> Result<Self, ErrorKind> {
        let refused = |reason: Refusal| ErrorKind::refused(Some(track), reason);
        let lane = splice.lane(track as usize);
        let plain = lane
            .plain()
            .or_else(|e| Self::shortened(&lane).map(Some).ok_or(e))?
            .ok_or(ErrorKind::NothingPlays)?;
        let first = plain.from.max(cut.map_or(plain.from, |c| c.from));
        let end = plain.to.min(cut.and_then(|c| c.to).unwrap_or(plain.to));
        if first >= end {
            return Err(ErrorKind::NothingPlays);
        }

        // Matroska writers use milliseconds. Round each boundary once,
        // then subtract adjacent positions so rounding cannot accumulate.
        let clock = if matches!(to, Container::Matroska | Container::WebM) {
            Clock::per_second(1000)
        } else {
            lane.clock()
        };
        let too_many = |_| refused(Refusal::TooManyFrames);
        let times = Self::order(&lane, plain, cut).map_err(refused)?;
        let at = |pts| {
            Exact::new(pts, lane.clock())
                .and_then(|p| p.plus(plain.shift))
                .ok_or(ErrorKind::TimeRange)
        };
        let mut selected = Vec::new();
        selected
            .try_reserve_exact(lane.available)
            .map_err(too_many)?;
        selected.resize(lane.available, false);
        let mut pictures = Vec::new();
        pictures.try_reserve_exact(times.len()).map_err(too_many)?;
        let origin = cut.map_or(Exact::ZERO, |cut| cut.from);
        let mut begin = None;
        let mut original_first = None;
        let mut prior = 0;
        for (index, &(pts, packet)) in times.iter().enumerate() {
            let start = at(pts)?;
            if start >= end {
                break;
            }
            let next = match times.get(index + 1) {
                Some(&(then, _)) => at(then)?.min(end),
                None => end,
            };
            if next <= first {
                continue;
            }
            if start >= next {
                return Err(refused(Refusal::OutOfOrder));
            }
            if pictures.is_empty()
                && start < first
                && next < end
                && matches!(to, Container::Mp4 { fragments: None })
            {
                original_first = next
                    .minus(start)
                    .and_then(|d| d.ticks_of(clock))
                    .and_then(|d| d.try_into().ok());
            }
            let first_on = *begin.get_or_insert(start.max(first));
            let zero = if matches!(to, Container::Matroska | Container::WebM) {
                // Round absolute boundaries once, including any lead.
                if pictures.is_empty() {
                    prior = first_on
                        .minus(origin)
                        .and_then(|t| t.ticks_of(clock))
                        .ok_or(ErrorKind::TimeRange)?;
                }
                origin
            } else {
                // MP4 states the wait in the movie's edit list.
                first_on
            };
            let slot = Slot::until(packet, prior, next, zero, clock)?;
            prior += i64::from(slot.duration);
            pictures.push(slot);
            selected[packet] = true;
        }
        let begin = begin.ok_or(ErrorKind::NothingPlays)?;
        let delay = begin
            .minus(origin)
            .filter(|t| *t >= Exact::ZERO)
            .ok_or(ErrorKind::TimeRange)?;
        Ok(Self {
            delay,
            clock,
            pictures,
            original_first,
            extra: 0,
            selected,
            range: Self::selection(splice, cut, end)?,
            to_end: end == plain.to,
        })
    }

    fn selection(
        splice: &Splice<'_>,
        cut: Option<Cut>,
        end: Exact,
    ) -> Result<Option<Range<Duration>>, ErrorKind> {
        let Some(cut) = cut else { return Ok(None) };
        let origin = splice.start.ok_or(ErrorKind::TimeRange)?;
        let since = |t: Exact| {
            t.minus(origin)
                .map(Exact::duration)
                .ok_or(ErrorKind::TimeRange)
        };
        Ok(Some(since(cut.from)?..since(end)?))
    }

    /// Two normal-speed edits can shorten the first picture without
    /// changing its coded duration. Treat this as one interval only if
    /// the skipped time lies entirely inside that same first picture.
    fn shortened(lane: &Lane<'_>) -> Option<Plain> {
        let placed = lane.placed()?;
        let (first, rest) = match placed.as_slice() {
            [first, rest] => (first, rest),
            [wait, first, rest] if matches!(wait.edit, Edit::Empty(_)) => (first, rest),
            _ => return None,
        };
        let Edit::Play {
            start: 0,
            length: Some(length),
        } = first.edit
        else {
            return None;
        };
        let Edit::Play { start, length: end } = rest.edit else {
            return None;
        };
        let mut visible = lane.times().filter(|(i, ..)| lane.all.is_visible(*i));
        let (_, at, _) = visible.next()?;
        let (_, second, _) = visible.next()?;
        let next = Exact::new(second, lane.clock())?;
        if at != 0
            || start != second
            || length.ticks == 0
            || Exact::of_span(length)? >= next
            || visible.any(|(_, pts, _)| pts < second)
        {
            return None;
        }
        Some(Plain {
            shift: rest.from.minus(next)?,
            from: first.from,
            to: rest.to,
            is_open: end.is_none(),
        })
    }

    /// Collect the visible packets once, without letting a corrupt table
    /// choose an unbounded allocation.
    fn order(
        lane: &Lane<'_>,
        plain: Plain,
        cut: Option<Cut>,
    ) -> Result<Vec<(i64, usize)>, Refusal> {
        if lane.available > Self::LIMIT {
            return Err(Refusal::TooManyFrames);
        }
        if !lane.missing().is_empty() || lane.missing_times().next().is_some() {
            return Err(Refusal::DamagedVideo);
        }
        let mut times = Vec::new();
        times
            .try_reserve_exact(lane.available)
            .map_err(|_| Refusal::TooManyFrames)?;
        let mut hidden = None;
        for (packet, frame) in lane.packets().enumerate() {
            if !lane.all.is_visible(packet) {
                hidden = hidden.max(frame.pts);
                continue;
            }
            let pts = frame.pts.ok_or(Refusal::DamagedVideo)?;
            times.push((pts, packet));
        }
        times.sort_unstable();

        // A final invisible block can determine the inferred end of a
        // Matroska track. It must never prolong a visible picture.
        if matches!(lane.all, crate::splice::packets::Packets::Made(..))
            && let Some(at) = hidden
            && times.last().is_none_or(|&(pts, _)| pts <= at)
        {
            return Err(Refusal::VideoTiming);
        }

        // An open edit includes the last sample even when the table
        // gives it no duration. No positive span can encode it.
        if plain.is_open
            && let Some(&(pts, _)) = times.last()
        {
            let start = Exact::new(pts, lane.clock())
                .and_then(|t| t.plus(plain.shift))
                .ok_or(Refusal::VideoTiming)?;
            if start >= plain.to && cut.and_then(|c| c.to).is_none_or(|to| to > start) {
                return Err(Refusal::VideoTiming);
            }
        }
        Ok(times)
    }

    /// A missing, duplicate or reordered release cannot be assigned a
    /// neighboring picture's timestamp. Skip only explicitly unselected pictures.
    pub(super) fn released(&self, packet: usize, index: usize) -> Result<Option<Slot>, Refusal> {
        if !self
            .selected
            .get(packet)
            .copied()
            .ok_or(Refusal::DamagedVideo)?
        {
            return Ok(None);
        }
        self.pictures
            .get(index)
            .copied()
            .filter(|s| s.packet == packet)
            .map(Some)
            .ok_or(Refusal::OutOfOrder)
    }

    /// Choose a level for the actual intervals between coded pictures.
    pub(super) fn h264(
        &mut self,
        format: media_picture::Format,
        qp: u8,
    ) -> Result<media_h264::Encoder, Refusal> {
        let first = self.pictures.first().ok_or(Refusal::NothingShown)?.duration;
        let result = self.at_rate(format, qp, first);
        if let Err(media_h264::EncodeError::Level) = result
            && let Some(full) = self.original_first
            && full > first
        {
            // Annex A.3.1 limits both removal and output intervals.
            // Keep the coded interval intact and shorten only playback.
            let encoder = self.at_rate(format, qp, full)?;
            self.extra = full - first;
            return Ok(encoder);
        }
        Ok(result?)
    }

    fn at_rate(
        &self,
        format: media_picture::Format,
        qp: u8,
        first: u32,
    ) -> Result<media_h264::Encoder, media_h264::EncodeError> {
        // The tail has no following picture. Even a one-tick cut there
        // cannot require the decoder to start another picture any sooner.
        let [_, rest @ .., last] = self.pictures.as_slice() else {
            return media_h264::Encoder::variable(format, (1, 1), qp);
        };
        let shortest = rest.iter().map(|p| p.duration).fold(first, u32::min);
        let fixed = first == last.duration && rest.iter().all(|p| p.duration == first);
        let rate = (self.clock.ticks_per_second(), shortest);
        if fixed {
            media_h264::Encoder::new(format, rate, qp)
        } else {
            media_h264::Encoder::variable(format, rate, qp)
        }
    }

    /// Start the second edit at a sync sample. Otherwise readers can
    /// deliver the first picture twice as preroll, with decreasing DTS.
    pub(super) const fn restart(&self, picture: usize) -> bool {
        self.extra != 0 && picture == 1
    }

    /// Only part of the first interval is skipped. All pictures are visible.
    pub(super) fn hidden(&self, track: u32) -> Option<Hidden> {
        (self.extra != 0).then(|| Hidden {
            track,
            before: Duration::ZERO,
            between: Span::new(self.extra.into(), self.clock).to_duration(),
            after: Duration::ZERO,
            bytes: 0,
        })
    }

    /// The MP4 media clock includes any unused part of the first picture.
    /// The audio interleaver continues to see the original movie times.
    pub(super) fn stored(&self, mut slot: Slot) -> Result<Slot, ErrorKind> {
        if slot.at == 0 {
            slot.duration = slot
                .duration
                .checked_add(self.extra)
                .ok_or(ErrorKind::TimeRange)?;
        } else {
            slot.at = slot
                .at
                .checked_add(i64::from(self.extra))
                .ok_or(ErrorKind::TimeRange)?;
        }
        Ok(slot)
    }

    /// Play the visible portion from its start. Starting a single edit
    /// inside a picture makes some players drop that picture altogether.
    pub(super) fn edits(&self) -> Result<Vec<Edit>, ErrorKind> {
        let mut edits = Vec::new();
        if self.delay != Exact::ZERO {
            edits.push(Edit::Empty(self.delay.span().ok_or(ErrorKind::TimeRange)?));
        }
        let mut start = 0;
        if self.extra != 0 {
            let first = self.pictures.first().ok_or(ErrorKind::NoFrames)?.duration;
            edits.push(Edit::Play {
                start,
                length: Some(Span::new(first.into(), self.clock)),
            });
            start = i64::from(first) + i64::from(self.extra);
        }
        if !edits.is_empty() {
            edits.push(Edit::Play {
                start,
                length: None,
            });
        }
        Ok(edits)
    }
}
