//! Presentation times of the pictures that will be encoded.

use std::ops::Range;
use std::time::Duration;

use media_types::Clock;

use crate::exact::Exact;
use crate::splice::lane::{Lane, Plain};
use crate::splice::{Cut, Splice};
use crate::{Container, ErrorKind, Refusal};

/// Timing on the output track, in presentation order. The decoder tags pictures
/// by input packet number so B pictures can be matched when they are released.
pub(super) struct Timeline {
    /// Initial wait relative to the selection, before the first video sample.
    pub(super) delay: Exact,

    /// Clock for the new track.
    pub(super) clock: Clock,

    /// Display order after the edit and any user cut.
    pub(super) pictures: Vec<Slot>,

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
        let plain = lane.plain()?.ok_or(ErrorKind::NothingPlays)?;
        let first = plain.from.max(cut.map_or(plain.from, |c| c.from));
        let end = plain.to.min(cut.and_then(|c| c.to).unwrap_or(plain.to));
        if first >= end {
            return Err(ErrorKind::NothingPlays);
        }

        // Matroska writers use milliseconds. Round each boundary once,
        // then subtract adjacent positions so rounding cannot accumulate.
        let clock = if to == Container::Matroska {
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
            let first_on = *begin.get_or_insert(start.max(first));
            let zero = if to == Container::Matroska {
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
            let until = next
                .minus(zero)
                .and_then(|t| t.ticks_of(clock))
                .ok_or(ErrorKind::TimeRange)?;
            let duration = u32::try_from(until - prior)
                .ok()
                .filter(|&d| d > 0)
                .ok_or(ErrorKind::TimeRange)?;
            pictures.push(Slot {
                packet,
                at: prior,
                duration,
            });
            selected[packet] = true;
            prior = until;
        }
        let begin = begin.ok_or(ErrorKind::NothingPlays)?;
        let delay = begin
            .minus(origin)
            .filter(|t| *t >= Exact::ZERO)
            .ok_or(ErrorKind::TimeRange)?;
        let range = if let Some(cut) = cut {
            let origin = splice.start.ok_or(ErrorKind::TimeRange)?;
            let since = |t: Exact| {
                t.minus(origin)
                    .map(Exact::duration)
                    .ok_or(ErrorKind::TimeRange)
            };
            Some(since(cut.from)?..since(end)?)
        } else {
            None
        };
        Ok(Self {
            delay,
            clock,
            pictures,
            selected,
            range,
            to_end: end == plain.to,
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

    pub(super) fn encoder(
        &self,
        format: media_picture::Format,
        qp: u8,
    ) -> Result<media_h264::Encoder, Refusal> {
        // The tail has no following picture. Even a one-tick cut there
        // cannot require the decoder to start another picture any sooner.
        let (last, earlier) = self.pictures.split_last().ok_or(Refusal::NothingShown)?;
        let Some(shortest) = earlier.iter().map(|p| p.duration).min() else {
            return Ok(media_h264::Encoder::variable(format, (1, 1), qp)?);
        };
        let fixed = earlier.iter().all(|p| p.duration == last.duration);
        let rate = (self.clock.ticks_per_second(), shortest);
        if fixed {
            Ok(media_h264::Encoder::new(format, rate, qp)?)
        } else {
            Ok(media_h264::Encoder::variable(format, rate, qp)?)
        }
    }
}
