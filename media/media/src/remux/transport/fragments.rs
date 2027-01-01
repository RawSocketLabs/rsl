//! Check the actual samples and times of the planned fragmented MP4 before
//! promising independent numbered segments in a DASH manifest.

use std::ops::Range;

use media_isobmff::{Code, Samples};
use media_types::{Clock, Discard, Edit, Packet, Segments, Span};

use super::{Avc, check_entry};
use crate::exact::Exact;
use crate::input::Input;
use crate::remux::AacTrack;
use crate::survey::MOST;
use crate::thumbnail::View;
use crate::{AacStream, Container, ErrorKind, Format, Plan, Refusal, Selection, Stored};

/// Values needed before writing either set of fragments.
pub(crate) struct DashSamples {
    /// Expected number of AVC pictures.
    pub(crate) count: u64,

    /// Ticks to add to both video clocks.
    pub(crate) shift: i64,

    /// First coded audio timestamp in the new file, before priming.
    pub(crate) audio_first: u64,
}

/// Place the first picture and first audible sample at the same instant
/// on both raw clocks. Keep the audio boundary when clipping a decoded
/// buffer on a nanosecond clock too.
fn common_start(video: Span, audio: Span) -> Result<(i64, u64), ErrorKind> {
    const NS: u128 = 1_000_000_000;

    let v = u128::from(video.clock.ticks_per_second());
    let rate = u128::from(audio.clock.ticks_per_second());
    let clock = Exact::common_divisor(v, rate);
    let (v, a) = (v / clock, rate / clock);
    let trim = u128::from(audio.ticks);
    let earliest = u128::from(video.ticks).div_ceil(v).max(trim.div_ceil(a));

    // GStreamer truncates both endpoints to nanoseconds. A whole AAC
    // frame has a rounded buffer duration. For a partial frame the
    // clipped duration is converted back to a whole number of samples
    // by rounding down. One missing nanosecond can expose a sample.
    let needed = if audio.ticks == u64::from(AacStream::FRAME_SAMPLES) {
        (trim * NS + rate / 2) / rate
    } else {
        (trim * NS).div_ceil(rate)
    };

    // At most 441 residues at 44.1 kHz and three at 48 kHz. An integral
    // nanosecond endpoint always works, so one cycle is sufficient.
    let cycle = clock / Exact::common_divisor(clock, NS);
    let start = (earliest..earliest + cycle)
        .find(|&t| t * NS / clock - (t * a - trim) * NS / rate >= needed)
        .ok_or(ErrorKind::TimeRange)?;
    let picture = i64::try_from(start * v).map_err(|_| ErrorKind::TimeRange)?;
    let first =
        u64::try_from(start * a - u128::from(audio.ticks)).map_err(|_| ErrorKind::TimeRange)?;
    Ok((picture, first))
}

impl AacTrack<'_> {
    /// With no companion video, every sample tick is a candidate.
    pub(crate) fn first_audio_tick(&self) -> Result<u64, ErrorKind> {
        let clock = self.lane.clock();
        let (_, first) = common_start(Span::new(0, clock), Span::new(self.before, clock))?;
        Ok(first)
    }
}

impl Selection<'_> {
    /// Require the complete video, including an exact sample count to
    /// check that the copy plan did not remove pictures at either end.
    pub(crate) fn dash_samples(
        &self,
        audio: Option<&AacTrack<'_>>,
    ) -> Result<DashSamples, ErrorKind> {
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
        let (shift, audio_first) = if let Some(audio) = audio {
            // The audio check requires an edit that places its audible
            // start at zero or a first timestamp of zero. Respect an
            // intentional video delay by refusing to erase it.
            if times.offset != 0 || times.present < times.decode || !track.enabled {
                return Err(ErrorKind::DashStart);
            }
            if track.duration.is_some_and(|n| n != 0 && n != times.total)
                || !movie.covers_presentation(track, times.total, Some(audio.audible()))
            {
                return Err(refused(Refusal::DashTiming));
            }
            let lead = Span::new(times.present.abs_diff(times.decode), timing.clock);
            let priming = Span::new(audio.before, audio.lane.clock());
            let (picture, first) = common_start(lead, priming)?;
            (
                picture
                    .checked_sub(times.present)
                    .ok_or(ErrorKind::TimeRange)?,
                first,
            )
        } else {
            (0, 0)
        };
        Ok(DashSamples {
            count,
            shift,
            audio_first,
        })
    }
}

impl Plan<Container> {
    /// Verify the actual fragmented track, including every retained
    /// priming sample and the last sample's possibly shortened duration.
    /// MPD segment times start at the first coded sample.
    pub(crate) fn dash_audio(
        &self,
        layout: &mut Segments,
        source: &AacTrack<'_>,
        first: u64,
    ) -> Result<(), ErrorKind> {
        let Stored::Mp4(movie) = self.result().stored() else {
            return Err(ErrorKind::DashInput);
        };
        let [track] = movie.tracks.as_slice() else {
            return Err(ErrorKind::DashInput);
        };
        let clock = source.lane.clock();
        if track.timing.clock != clock || !track.timing.edits.is_empty() {
            return Err(ErrorKind::DashAudio);
        }
        let mut expected = source.lane.packets();
        let mut written = movie.samples.iter().flat_map(Samples::packets);
        let mut next = first;
        for segment in &mut layout.media {
            let end = ticks(segment.end, clock).map_err(|_| ErrorKind::DashAudio)?;
            if end <= next {
                return Err(ErrorKind::DashAudio);
            }
            while next < end {
                let original = expected.next().ok_or(ErrorKind::DashAudio)?;
                let packet = written.next().ok_or(ErrorKind::DashAudio)?;
                let stamp = i64::try_from(next).map_err(|_| ErrorKind::TimeRange)?;
                if !original.key
                    || !packet.key
                    || packet.setup != 0
                    || packet.pts != Some(stamp)
                    || packet.dts != Some(stamp)
                    || packet.duration != original.duration
                    || payload(&packet, &segment.bytes).is_err()
                {
                    return Err(ErrorKind::DashAudio);
                }
                let duration = packet.duration.ok_or(ErrorKind::DashAudio)?;
                next = next.checked_add(duration).ok_or(ErrorKind::TimeRange)?;
            }
            if next != end {
                return Err(ErrorKind::DashAudio);
            }
            segment.end = Span::new(end - first, clock);
        }
        if expected.next().is_some() || written.next().is_some() {
            return Err(ErrorKind::DashAudio);
        }
        Ok(())
    }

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

#[cfg(test)]
mod tests {
    use media_types::{Clock, Span};

    use super::common_start;

    #[test]
    fn every_supported_trim_clips_to_the_same_sample_in_nanoseconds() {
        const NS: u64 = 1_000_000_000;
        for rate in [44_100, 48_000] {
            for video in [rate, 24_000, 30_000, 90_000, 44_101] {
                let v = Span::new(2002, Clock::per_second(video));
                for trim in 0..=1024 {
                    let a = Span::new(trim, Clock::per_second(rate));
                    let (picture, first) = common_start(v, a).unwrap();
                    let p = u64::try_from(picture).unwrap();
                    let hz = u64::from(rate);
                    assert!(p >= v.ticks);
                    assert_eq!(p * hz, (first + trim) * u64::from(video));

                    // Drop the complete buffer if its rounded duration fits.
                    // Otherwise GStreamer discards only complete samples.
                    let skip = p * NS / u64::from(video) - first * NS / hz;
                    let clipped = if skip >= (1024 * NS + hz / 2) / hz {
                        1024
                    } else {
                        skip * hz / NS
                    };
                    assert_eq!(clipped, trim, "video {video}, audio {rate}");
                }
            }
        }
    }

    #[test]
    fn the_first_common_timestamp_fits_both_prerolls() {
        for (video, lead, audio, trim, picture, first) in [
            (30_000, 2002, 48_000, 1024, 2005, 2184),
            (24_000, 0, 44_100, 1024, 560, 5),
            (44_100, 0, 44_100, 1024, 1025, 1),
            (48_000, 0, 48_000, 1, 3, 2),
            (44_100, 0, 44_100, 3, 7, 4),
            (44_101, 1, 44_100, 1, 44_101, 44_099),
            (30_000, 0, 44_100, 0, 0, 0),
        ] {
            let v = Span::new(lead, Clock::per_second(video));
            let a = Span::new(trim, Clock::per_second(audio));
            assert_eq!(common_start(v, a).unwrap(), (picture, first));
        }
        let slow = Span::new(u64::MAX, Clock::per_second(1));
        let fast = Span::new(0, Clock::per_second(48_000));
        assert!(common_start(slow, fast).is_err());
        assert!(common_start(fast, slow).is_err());
    }
}
