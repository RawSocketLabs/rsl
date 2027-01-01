//! Check the actual samples and times of the planned fragmented MP4 before
//! promising independent numbered segments in a DASH manifest.

use std::ops::Range;

use media_isobmff::{Code, Samples};
use media_types::{Clock, Discard, Edit, Packet, Segments, Span};

use super::{Avc, check_entry};
use crate::input::Input;
use crate::survey::MOST;
use crate::thumbnail::View;
use crate::{Container, ErrorKind, Format, Plan, Refusal, Selection, Stored};

impl Selection<'_> {
    /// Require the complete video, including an exact sample count to
    /// check that the copy plan did not remove pictures at either end.
    pub(crate) fn dash_samples(&self) -> Result<u64, ErrorKind> {
        let source = self.source();
        let indices = self.indices()?;
        let (Format::Mp4 { .. }, Stored::Mp4(movie), &[index]) =
            (source.format(), source.stored(), indices.as_slice())
        else {
            return Err(ErrorKind::DashInput);
        };
        let track = &movie.tracks[index as usize];
        if track.handler != Code::VIDE || self.range.is_some() {
            return Err(ErrorKind::DashInput);
        }
        let refused = |why| ErrorKind::refused(Some(index), why);
        let [entry] = track.entries.as_slice() else {
            return Err(refused(Refusal::VideoSetups));
        };
        if entry.external {
            return Err(refused(Refusal::External));
        }
        check_entry(entry, index).map_err(|error| match error {
            ErrorKind::TransportInput => ErrorKind::DashInput,
            other => other,
        })?;
        if source.is_damaged() {
            return Err(refused(Refusal::DamagedVideo));
        }
        let runs = movie.samples.iter().filter(|s| s.track == index);
        let count = movie.clear_sample_count(index)?;
        if count > MOST as u64 {
            return Err(refused(Refusal::TooManyFrames));
        }

        // Remuxing can restore a hidden IDR or stretch a sample across a
        // gap. Check the original edit and both clocks before either can
        // happen. The segment pass below checks display slot uniqueness.
        let mut packets = runs.flat_map(Samples::packets).peekable();
        let first = packets.peek().ok_or_else(|| refused(Refusal::EmptyFrame))?;
        let timing = &track.timing;
        let mut times =
            Pictures::new(first, count, timing.clock, &timing.edits).map_err(refused)?;
        let mut remaining = movie
            .media_bytes()
            .ok_or_else(|| refused(Refusal::DamagedVideo))?;
        for packet in packets {
            super::check_picture(movie, &packet, &mut remaining).map_err(refused)?;
            times.slot(&packet, 0).map_err(refused)?;
        }
        if times.next != times.total {
            return Err(refused(Refusal::DashTiming));
        }
        Ok(count)
    }
}

impl Plan<Container> {
    /// Convert movie-clock boundaries to exact offsets from the first
    /// picture on the output track clock. Return the configuration and the
    /// sample time that maps to the beginning of the DASH Period.
    pub(crate) fn dash_video(
        &self,
        layout: &mut Segments,
        count: u64,
    ) -> Result<(dash::Avc, u64), ErrorKind> {
        let Stored::Mp4(movie) = self.result().stored() else {
            return Err(ErrorKind::DashInput);
        };
        let index = self.tracks()[0];
        let refused = |why| ErrorKind::refused(Some(index), why);
        let (view, entry) = View::flat_mp4(movie, 0, 0).map_err(refused)?;
        check_entry(entry, index)?;
        let mut avc = Avc::from_entry(entry, &view, false).map_err(refused)?;
        let size = entry
            .video
            .ok_or_else(|| refused(Refusal::TransportDisplay))?;
        let mut packets = movie.samples.iter().flat_map(Samples::packets).peekable();
        let first = packets.peek().ok_or_else(|| refused(Refusal::EmptyFrame))?;
        let timing = &movie.tracks[0].timing;
        if !timing.edits.is_empty() {
            return Err(refused(Refusal::Edits));
        }
        let mut times =
            Pictures::new(first, count, timing.clock, &timing.edits).map_err(refused)?;
        let video = dash::Avc {
            width: size.width.into(),
            height: size.height.into(),
            profile: avc.profile,
            frame_ticks: times.frame,
        };
        let mut seen = Vec::new();
        self.inspect_output(|input| {
            for segment in &mut layout.media {
                let end = ticks(segment.end, timing.clock).map_err(refused)?;
                let end = end
                    .checked_sub(times.offset)
                    .ok_or_else(|| refused(Refusal::DashTiming))?;
                let frames = times.frames_until(end).map_err(refused)?;
                seen.clear();
                seen.try_reserve_exact(frames)
                    .map_err(|_| refused(Refusal::TooManyFrames))?;
                seen.resize(frames, false);
                let start = times.next;
                for _ in 0..frames {
                    let packet = packets
                        .next()
                        .ok_or_else(|| refused(Refusal::DamagedVideo))?;
                    let slot = times.slot(&packet, start).map_err(refused)?;
                    let used = seen
                        .get_mut(slot)
                        .ok_or_else(|| refused(Refusal::DashTiming))?;
                    if *used {
                        return Err(refused(Refusal::DashTiming));
                    }
                    *used = true;
                    let range = payload(&packet, &segment.bytes).map_err(refused)?;
                    let picture = avc.inspect(input.get(range)?).map_err(refused)?;
                    if packet.key && !picture.random_access {
                        return Err(refused(Refusal::DashAccess));
                    }
                }
                segment.end = Span::new(end, timing.clock);
            }
            if packets.next().is_some() || times.next != times.total {
                return Err(refused(Refusal::DashTiming));
            }
            Ok(())
        })?;
        Ok((video, times.offset))
    }
}

/// A segment must contain all the bytes of each picture it advertises.
fn payload(packet: &Packet, segment: &Range<u64>) -> Result<Range<u64>, Refusal> {
    let mut ranges = packet.payload.ranges();
    let Some(range) = ranges.next().filter(|_| ranges.len() == 0) else {
        return Err(Refusal::DamagedVideo);
    };
    if range.start < segment.start || range.end > segment.end || range.is_empty() {
        return Err(Refusal::DamagedVideo);
    }
    let bytes = range.end - range.start;
    if bytes > Input::LARGEST_FRAME {
        return Err(Refusal::LargeFrame { bytes });
    }
    Ok(range)
}

/// A movie clock can be a multiple of the track clock. Never round a
/// boundary onto a different picture.
fn ticks(span: Span, clock: Clock) -> Result<u64, Refusal> {
    let n = u128::from(span.ticks) * u128::from(clock.ticks_per_second());
    let d = u128::from(span.clock.ticks_per_second());
    if !n.is_multiple_of(d) {
        return Err(Refusal::DashTiming);
    }
    u64::try_from(n / d).map_err(|_| Refusal::DashTiming)
}

/// One segment at a time, in decode order. The timeline has a fixed
/// number of display slots. A separate flag per slot allows B pictures.
struct Pictures {
    /// Decode time of the first picture, before movie edits.
    decode: i64,

    /// Presentation time of the first picture, before movie edits.
    present: i64,

    /// Presentation time after applying any source edit.
    offset: u64,

    /// Length of one picture, in track ticks.
    frame: u32,

    /// Ticks occupied by all the selected pictures.
    total: u64,

    /// Decode time relative to the first picture.
    next: u64,
}

impl Pictures {
    fn new(first: &Packet, count: u64, clock: Clock, edits: &[Edit]) -> Result<Self, Refusal> {
        let frame = first
            .duration
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0)
            .ok_or(Refusal::DashTiming)?;
        let decode = first.dts.ok_or(Refusal::DashTiming)?;
        let present = first.pts.ok_or(Refusal::DashTiming)?;
        let total = count
            .checked_mul(u64::from(frame))
            .ok_or(Refusal::DashTiming)?;
        let offset = match edits {
            [] => u64::try_from(present).map_err(|_| Refusal::DashTiming)?,
            [Edit::Play { start, length }] if *start == present => {
                if let Some(length) = length
                    && ticks(*length, clock)? != total
                {
                    return Err(Refusal::Edits);
                }
                0
            }
            _ => return Err(Refusal::Edits),
        };
        Ok(Self {
            decode,
            present,
            offset,
            frame,
            total,
            next: 0,
        })
    }

    fn frames_until(&self, end: u64) -> Result<usize, Refusal> {
        let frame = u64::from(self.frame);
        if end <= self.next || end > self.total || !(end - self.next).is_multiple_of(frame) {
            return Err(Refusal::DashTiming);
        }
        usize::try_from((end - self.next) / frame).map_err(|_| Refusal::TooManyFrames)
    }

    /// Check the next decode interval and find its display position
    /// relative to the first picture of the segment.
    fn slot(&mut self, packet: &Packet, start: u64) -> Result<usize, Refusal> {
        let frame = u64::from(self.frame);
        if packet.setup != 0
            || packet.discard != Discard::default()
            || packet.duration != Some(frame)
            || packet.dts.ok_or(Refusal::DashTiming)?
                != self
                    .decode
                    .checked_add_unsigned(self.next)
                    .ok_or(Refusal::DashTiming)?
        {
            return Err(Refusal::DashTiming);
        }
        let pts = packet.pts.ok_or(Refusal::DashTiming)?;
        let base = self
            .present
            .checked_add_unsigned(start)
            .ok_or(Refusal::DashTiming)?;
        if pts < base || (self.next == start && (pts != base || !packet.key)) {
            return Err(Refusal::DashAccess);
        }
        let relative = pts.abs_diff(base);
        if !relative.is_multiple_of(frame) || relative >= self.total - start {
            return Err(Refusal::DashTiming);
        }
        self.next += frame;
        usize::try_from(relative / frame).map_err(|_| Refusal::DashTiming)
    }
}
