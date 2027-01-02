//! What is taken of a track, and how its packets are changed to fit a cut.

use std::iter;
use std::ops::Range;
use std::time::Duration;

use media_types::{Edit, Packet, Packing, Payload, Span};

use super::Header;
use super::lane::Lane;
use crate::exact::Exact;
use crate::{Caveat, Codec, ErrorKind, Hidden, Kind, Refusal};

/// What is changed about packets so that a cut does not go through any. Many players get those wrong.
#[derive(Clone, Copy)]
enum Fitting {
    /// Nothing.
    None,

    /// The packet at `place`, which is the one that is on when the cut starts, starts `by` ticks later. The
    /// time it is decoded at only moves if it `decodes_later`.
    Later {
        place: usize,
        by: u64,
        decodes_later: bool,
    },

    /// Uncompressed sound that is outside of these times is left out.
    Trimmed { from: i64, to: i64, frame: Frame },
}

/// The smallest piece of uncompressed sound: one value for each channel.
#[derive(Clone, Copy)]
struct Frame {
    ticks: u64,

    bytes: u64,
}

impl Frame {
    /// That of a track. `None` if it is not uncompressed sound, or can't be divided for sure.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "it is a whole number above zero"
    )]
    fn of(lane: &Lane<'_>) -> Option<Self> {
        let [setup] = &lane.described.setups[..] else {
            return None;
        };
        let sound = setup.sound.as_ref()?;
        let bits = match setup.codec {
            Codec::Pcm => sound.bits?,
            Codec::MuLaw | Codec::ALaw => 8,
            _ => return None,
        };
        let bits = bits.checked_mul(sound.channels)?;
        let clock = f64::from(lane.clock().ticks_per_second());
        let ticks = clock / sound.rate?;
        let is_whole = bits > 0 && bits.is_multiple_of(8) && setup.packing == Packing::Whole;
        (is_whole && ticks >= 1.0 && ticks.fract() == 0.0).then_some(Self {
            ticks: ticks as u64,
            bytes: u64::from(bits / 8),
        })
    }

    /// What of `packet` is on from one time to another.
    fn trim(self, mut packet: Packet, from: i64, to: i64) -> Packet {
        let (Some(pts), Some(dts), Some(duration)) = (packet.pts, packet.dts, packet.duration)
        else {
            return packet;
        };
        let Some(bytes) = packet.payload.ranges().next() else {
            return packet;
        };
        let count = duration / self.ticks;
        if count * self.ticks != duration
            || count.checked_mul(self.bytes) != Some(bytes.end - bytes.start)
        {
            return packet;
        }
        let before = from.saturating_sub(pts).max(0).unsigned_abs() / self.ticks;
        let until = to
            .saturating_sub(pts)
            .max(0)
            .unsigned_abs()
            .div_ceil(self.ticks)
            .min(count);
        let Some(left) = until.checked_sub(before).filter(|&left| left > 0) else {
            return packet;
        };
        let later = before * self.ticks;
        packet.pts = pts.checked_add_unsigned(later);
        packet.dts = dts.checked_add_unsigned(later);
        packet.duration = Some(left * self.ticks);
        let at = bytes.start + before * self.bytes;
        packet.payload = Payload::contiguous(at, left * self.bytes).unwrap_or(packet.payload);
        packet
    }
}

/// What is taken of a track.
pub(super) struct Take<'a> {
    pub(super) lane: Lane<'a>,
    pub(super) edits: Vec<Edit>,

    /// Places of the packets.
    pub(super) range: Range<usize>,

    fitting: Fitting,

    /// Whether decoding can't start at the first.
    pub(super) keyless: bool,

    /// When the first is on, if those after it that are on before it are left out.
    earliest: Option<i64>,

    /// End tick of the last subtitle sample when cut through a cue.
    subtitle_end: Option<i64>,
}

impl<'a> Take<'a> {
    /// All of it, as far as it is there.
    pub(super) fn whole(lane: Lane<'a>, edits: Vec<Edit>) -> Self {
        let range = 0..lane.available;
        Self::new(lane, edits, range, Fitting::None, false)
    }

    /// What it takes to show `edits`. It starts with what goes with a time that is `ahead` of that, or earlier
    /// if decoding has to start there. `None` if there is nothing to show.
    pub(super) fn part(lane: Lane<'a>, edits: Vec<Edit>, ahead: Exact) -> Option<Self> {
        let shown = lane.shown(&edits)?;
        let is_sound = lane.described.kind == Kind::Audio;
        // The last picture stays if an edit is longer than the track, but sound ends.
        if is_sound && lane.played.is_none_or(|(_, end)| end <= shown.start) {
            return None;
        }
        let (_, on) = lane.on_at(shown.start)?;
        let times = lane
            .times()
            .filter(|&(at, pts, _)| pts >= on && pts < shown.end && lane.all.is_visible(at));
        let (last, ..) = times.last()?;
        let wait = Lane::wait(&edits)?;
        let ahead = ahead.plus(wait)?.max(Exact::ZERO).ticks_of(lane.clock())?;

        let from = shown.start.saturating_sub(ahead);
        let (start, is_key) = lane.decode_from(from)?;
        let settled = lane.settled(start);
        let start = if settled < start {
            let keys = lane.times().take_while(|&(place, ..)| place <= settled);
            let key = keys.filter(|&(_, _, is_key)| is_key).last();
            key.map_or(0, |(place, ..)| place)
        } else {
            start
        };
        let keyless = !is_key && lane.described.kind == Kind::Video;
        let fitting = if let Some(frame) = Frame::of(&lane) {
            let to = shown.end;
            Fitting::Trimmed { from, to, frame }
        } else if let Some((place, by)) = lane.cut_into(&edits) {
            // It can't move past the next, which is decoded when it was before.
            let packet = lane.packets().nth(place)?;
            Fitting::Later {
                place,
                by,
                decodes_later: packet.duration > Some(by),
            }
        } else {
            Fitting::None
        };
        Some(Self::new(lane, edits, start..last + 1, fitting, keyless))
    }

    fn new(
        lane: Lane<'a>,
        edits: Vec<Edit>,
        range: Range<usize>,
        fitting: Fitting,
        keyless: bool,
    ) -> Self {
        Self {
            lane,
            edits,
            range,
            fitting,
            keyless,
            earliest: None,
            subtitle_end: None,
        }
    }

    /// Only what it takes to show `edits`, for sound and text in a file with fragments.
    pub(super) fn shown(lane: Lane<'a>, edits: Vec<Edit>) -> Option<Self> {
        let ahead = Exact::ZERO.minus(Lane::wait(&edits)?)?;
        Self::part(lane, edits, ahead)
    }

    /// The pictures at these places, of which `edits` show all. Those that are on before the first are left out.
    /// They need others from before that, or else they would be the first.
    pub(super) fn pictures(lane: Lane<'a>, edits: Vec<Edit>, range: Range<usize>) -> Option<Self> {
        let start = lane.shown(&edits)?.start;
        let first = lane.packets().nth(range.start)?;
        let by = start.checked_sub(first.pts?)?;
        let by = u64::try_from(by)
            .ok()
            .filter(|&by| by > 0 && lane.all.is_visible(range.start));
        let fitting = by.map_or(Fitting::None, |by| Fitting::Later {
            place: range.start,
            by,
            decodes_later: first.duration > Some(by),
        });
        // Whether it has a keyframe was found out when they were chosen.
        let mut take = Self::new(lane, edits, range, fitting, false);
        take.earliest = Some(start);
        Some(take)
    }

    pub(super) fn is_video(&self) -> bool {
        self.lane.described.kind == Kind::Video
    }

    /// Some fragmented MP4 files delay sound by stretching the first AAC
    /// packet. If that packet becomes preroll, players that skip a count
    /// of decoded samples would swallow the gap again as actual sound.
    /// Keep all its bytes and move only the hidden packet up to the next.
    pub(super) fn fit_aac(&mut self, header: &Header<'_>) -> Result<(), ErrorKind> {
        if self.range.start != 0 || self.lane.described.kind != Kind::Audio {
            return Ok(());
        }
        let Some(packet) = self.lane.packets().next() else {
            return Ok(());
        };
        let Some(setup) = self.lane.described.setups.get(packet.setup as usize) else {
            return Ok(());
        };
        if setup.codec != Codec::Aac || packet.pts != packet.dts {
            return Ok(());
        }
        let Some(frame) = header.aac_ticks(self.lane.described.index, packet.setup) else {
            return Ok(());
        };
        let (Some(at), Some(duration)) = (packet.pts, packet.duration.filter(|&d| d > frame))
        else {
            return Ok(());
        };
        let Some(Edit::Play { start, length }) = self.edits.last().copied() else {
            return Ok(());
        };
        if !matches!(&self.edits[..], [_] | [Edit::Empty(_), _])
            || start < at.checked_add_unsigned(frame).ok_or(ErrorKind::TimeRange)?
        {
            return Ok(());
        }
        let next = at
            .checked_add_unsigned(duration)
            .ok_or(ErrorKind::TimeRange)?;
        if start < next {
            // The cut is inside the silent gap. State the remaining wait
            // separately, so that only one AAC frame is skipped.
            let wait = Span::new(next.abs_diff(start), self.lane.clock());
            let before = match self.edits[0] {
                Edit::Empty(first) => first.plus(wait).ok_or(ErrorKind::TimeRange)?,
                _ => wait,
            };
            let length = match length {
                Some(len) => Some(
                    len.minus(wait)
                        .filter(|span| span.ticks > 0)
                        .ok_or(ErrorKind::NoSound)?,
                ),
                None => None,
            };
            self.edits = vec![
                Edit::Empty(before),
                Edit::Play {
                    start: next,
                    length,
                },
            ];
        }
        self.fitting = Fitting::Later {
            place: 0,
            by: duration - frame,
            decodes_later: true,
        };
        Ok(())
    }

    /// Some MP4 readers clamp the end of an edit to the unedited duration,
    /// even when that edit follows an empty one. Keep only enough hidden
    /// packets to cover the difference. Never copy a long private tail.
    pub(super) fn cover_delay(&mut self, caveats: &mut Vec<Caveat>) {
        let [Edit::Empty(wait), Edit::Play { start, length }] = self.edits[..] else {
            return;
        };
        // With uncompressed audio a reader may regroup samples into its
        // own packets and play part of any extra data. This also applies
        // to tracks with several descriptions that Frame::of cannot trim.
        if self.lane.described.kind != Kind::Audio
            || self
                .lane
                .described
                .setups
                .iter()
                .any(|s| matches!(s.codec, Codec::Pcm | Codec::MuLaw | Codec::ALaw))
        {
            return;
        }
        if let Some(end) = self.covering_end(wait, start, length) {
            self.range.end = end;
        } else {
            caveats.push(Caveat::AudioEnd {
                track: self.lane.described.index,
            });
        }
    }

    /// Extend only when the whole difference fits within a quarter second
    /// after the cut. Keep neither a partial extension nor a gap.
    fn covering_end(&self, wait: Span, start: i64, length: Option<Span>) -> Option<usize> {
        let clock = self.lane.clock();
        let first = self.packets().next()?.pts?;
        let last = self.packets().last()?;
        let mut end = last.pts?.checked_add_unsigned(last.duration?)?;
        let length = match length {
            Some(span) => Exact::of_span(span)?,
            None => Exact::new(end.checked_sub(start)?, clock)?,
        };
        let needed = first.checked_add(Exact::of_span(wait)?.plus(length)?.ticks_of(clock)?)?;
        if end >= needed {
            return Some(self.range.end);
        }
        let until = start.checked_add(length.ticks_of(clock)?)?;

        // On a packet boundary FFmpeg only shortens the last packet
        // if the unedited end falls strictly inside it. A later packet
        // that already plays in full needs no extra hidden sound. The
        // source's last packet may itself be shortened, e.g. AAC padding.
        if end == until
            && self.range.end < self.lane.available
            && needed.abs_diff(end) >= last.duration?
        {
            return Some(self.range.end);
        }
        let limit = until.saturating_add(i64::from(clock.ticks_per_second() / 4));
        if needed > limit {
            return None;
        }
        for (place, packet) in self.lane.packets().enumerate().skip(self.range.end) {
            if packet.pts != Some(end) || packet.duration? == 0 {
                return None;
            }
            end = end.checked_add_unsigned(packet.duration?)?;
            if end > limit {
                return None;
            }
            if end >= needed {
                return Some(place + 1);
            }
        }
        None
    }

    /// An edit without a length lasts as long as the packets. Gives it one if they don't end when those of the
    /// source do, because the last picture was not the last to be decoded.
    pub(super) fn fix_end(&mut self) {
        if Lane::end_of(self.packets()) == self.lane.end {
            return;
        }
        let clock = self.lane.clock();
        for edit in &mut self.edits {
            if let Edit::Play {
                start,
                length: length @ None,
            } = edit
            {
                let ticks = self.lane.end.saturating_sub(*start).max(0);
                *length = Some(Span::new(ticks.unsigned_abs(), clock));
            }
        }
    }

    /// Shorten the last cue for players that ignore the end of an edit.
    pub(super) fn clip_subtitle_end(&mut self) -> Result<(), ErrorKind> {
        let Some(length) = self.edits.last().and_then(Edit::length) else {
            return Ok(());
        };
        let clock = self.lane.clock();
        let ticks = Exact::of_span(length).and_then(|length| length.whole_ticks_of(clock));
        let end = self
            .edits
            .last()
            .and_then(Edit::start)
            .zip(ticks)
            .and_then(|(start, ticks)| start.checked_add(ticks))
            .ok_or_else(|| {
                ErrorKind::refused(Some(self.lane.described.index), Refusal::SubtitleTiming)
            })?;
        self.subtitle_end = Some(end);
        Ok(())
    }

    pub(super) fn packets(&self) -> impl Iterator<Item = Packet> + use<'a> {
        let packets = self.lane.packets().enumerate().skip(self.range.start);
        let fitting = self.fitting;
        let packets = packets.take(self.range.len());
        let packets = packets.map(move |(at, packet)| match fitting {
            Fitting::None => packet,
            Fitting::Later {
                place,
                by,
                decodes_later,
            } => Self::later(packet, place.checked_sub(at), by, decodes_later),
            Fitting::Trimmed { from, to, frame } => frame.trim(packet, from, to),
        });
        let all = self.earliest.map(|_| self.lane.all.clone());
        let first = self.range.start;
        let subtitle_end = self.subtitle_end;
        Self::without_earlier(packets, self.earliest, move |n| {
            all.as_ref().is_none_or(|all| all.is_visible(first + n))
        })
        .map(move |mut packet| {
            if let Some((end, (at, duration))) = subtitle_end.zip(packet.dts.zip(packet.duration)) {
                packet.duration = Some(duration.min(end.saturating_sub(at).max(0).unsigned_abs()));
            }
            packet
        })
    }

    /// Leaves out what is on before `earliest`, except for the first. The one before each lasts longer instead.
    fn without_earlier(
        packets: impl Iterator<Item = Packet>,
        earliest: Option<i64>,
        visible: impl Fn(usize) -> bool,
    ) -> impl Iterator<Item = Packet> {
        let mut packets = packets.enumerate().peekable();
        iter::from_fn(move || {
            let (_, mut packet) = packets.next()?;
            let is_earlier = |(at, next): &(usize, Packet)| {
                next.pts.zip(earliest).is_some_and(|(a, b)| a < b) && visible(*at)
            };
            while let Some((_, left_out)) = packets.next_if(is_earlier) {
                let both = packet.duration.zip(left_out.duration);
                packet.duration = both.and_then(|(one, other)| one.checked_add(other));
            }
            Some(packet)
        })
    }

    /// Makes `packet` start `by` ticks later if it is the one, and the one before it last until then. `ahead` is
    /// how many packets it is before that.
    fn later(mut packet: Packet, ahead: Option<usize>, by: u64, decodes_later: bool) -> Packet {
        if ahead == Some(0) {
            packet.pts = packet.pts.and_then(|pts| pts.checked_add_unsigned(by));
        }
        if decodes_later {
            if ahead == Some(0) {
                packet.dts = packet.dts.and_then(|dts| dts.checked_add_unsigned(by));
                packet.duration = packet.duration.and_then(|ticks| ticks.checked_sub(by));
            } else if ahead == Some(1) {
                packet.duration = packet.duration.and_then(|ticks| ticks.checked_add(by));
            }
        }
        packet
    }

    /// What is in the new file and not shown.
    pub(super) fn hidden(&self) -> Option<Hidden> {
        let frames = self.frames();
        let seen = self.seen(&frames);
        let (first, last) = (seen.first()?.start, seen.last()?.end);
        let is_seen = |frame: &Range<i64>| {
            let next = seen.partition_point(|seen| seen.end <= frame.start);
            let next = seen.get(next);
            !frame.is_empty() && next.is_some_and(|seen| seen.start < frame.end)
        };
        let unseen = frames.iter().filter(|(frame, _)| !is_seen(frame));

        let clock = self.lane.clock();
        let length = |from: i64, to: i64| {
            let ticks = to.saturating_sub(from).max(0);
            Exact::new(ticks, clock).map_or(Duration::ZERO, Exact::duration)
        };
        let gaps = seen.windows(2).map(|two| length(two[0].end, two[1].start));
        let hidden = Hidden {
            track: self.lane.described.index,
            before: length(frames.first()?.0.start, first),
            between: gaps.sum(),
            after: length(last, Lane::end_of(self.packets())),
            bytes: unseen.map(|(_, bytes)| bytes).sum(),
        };
        let time = hidden.before + hidden.between + hidden.after;
        // Pictures that last no time are not shown either.
        (time > Duration::ZERO || hidden.bytes > 0).then_some(hidden)
    }

    /// When each packet is on if nothing else is said, and its size, in the order they are shown.
    fn frames(&self) -> Vec<(Range<i64>, u64)> {
        let starts = self
            .packets()
            .filter_map(|packet| Some((packet.pts?, packet.payload.stored_len())));
        let mut starts: Vec<_> = starts.collect();
        starts.sort_by_key(|&(start, _)| start);
        // The last picture stays, but sound ends.
        let end = if self.lane.described.kind == Kind::Audio {
            Lane::end_of(self.packets())
        } else {
            i64::MAX
        };
        let nexts = starts.iter().skip(1).map(|&(start, _)| start).chain([end]);
        let nexts: Vec<_> = nexts.collect();
        let frames = starts.into_iter().zip(nexts);
        frames
            .map(|((start, bytes), next)| (start..next, bytes))
            .collect()
    }

    /// Which times of `frames` the edits show, in order and apart from each other. One that holds a frame shows
    /// all there is of it.
    fn seen(&self, frames: &[(Range<i64>, u64)]) -> Vec<Range<i64>> {
        let ranges = self.lane.shown_by_each(&self.edits);
        let edits = self.edits.iter().filter(|edit| edit.start().is_some());
        let ranges = ranges.zip(edits).map(|(range, edit)| match edit {
            Edit::Hold { at, .. } => {
                let place = frames.partition_point(|(frame, _)| frame.start <= *at);
                let held = place.checked_sub(1).map(|place| frames[place].0.clone());
                held.unwrap_or(range)
            }
            _ => range,
        });
        let mut ranges: Vec<_> = ranges.collect();
        ranges.sort_by_key(|range| range.start);
        let mut seen: Vec<Range<i64>> = Vec::new();
        for range in ranges {
            match seen.last_mut() {
                Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
                _ => seen.push(range),
            }
        }
        seen
    }
}
