//! Preserve presentation offsets and decode order with a single exact clock shift.

use media_mpegts::AvcMuxer;
use media_types::{Discard, Edit, Packet};

use super::Target;
use crate::exact::Exact;
use crate::splice::lane::Lane;
use crate::{Caveat, Moment, Refusal};

/// The start of a continuous sequence of pictures, before file edits.
pub(super) struct Timing {
    /// First decode time on the source clock.
    origin: Moment,

    /// Added only when a program clock must precede decoding.
    lead: u64,

    /// Earliest presentation time on the transport clock.
    pub(super) first: u64,

    /// Total presentation duration in transport ticks, including the final picture.
    pub(super) duration: u64,

    /// One setup must apply to the entire program.
    pub(super) setup: usize,
}

impl Timing {
    /// Check both orders before reading samples. Decode durations only
    /// describe presentation intervals when they also tile in display order.
    pub(super) fn of(lane: &Lane<'_>, target: Target, movie: &crate::Mp4) -> Result<Self, Refusal> {
        let first = lane.packets().next().ok_or(Refusal::EmptyFrame)?;
        let origin = Moment::new(first.dts.ok_or(Refusal::TransportTiming)?, lane.clock());
        let mut times = Self {
            origin,
            lead: match target {
                Target::Program => AvcMuxer::LEAD,
                Target::Rtp => 0,
            },
            first: 0,
            duration: 0,
            setup: first.setup as usize,
        };
        let mut shown = Vec::new();
        shown
            .try_reserve_exact(lane.available)
            .map_err(|_| Refusal::TooManyFrames)?;
        let mut remaining = movie.media_bytes().ok_or(Refusal::DamagedVideo)?;
        let mut next = origin.ticks;
        for packet in lane.packets() {
            super::check_picture(movie, &packet, &mut remaining)?;
            if packet.setup != first.setup {
                return Err(Refusal::VideoSetups);
            }
            let (Some(pts), Some(dts), Some(duration)) = (packet.pts, packet.dts, packet.duration)
            else {
                return Err(Refusal::TransportTiming);
            };
            if dts != next || duration == 0 || packet.discard != Discard::default() {
                return Err(Refusal::TransportTiming);
            }
            next = dts
                .checked_add_unsigned(duration)
                .ok_or(Refusal::TransportTiming)?;
            let end = pts
                .checked_add_unsigned(duration)
                .ok_or(Refusal::TransportTiming)?;
            let (presentation, decode, interval) = times.stamps(&packet)?;

            // Direct RTP has no program clock. Keep the decode interval
            // and reordering delay below half the timestamp period.
            if presentation < decode
                || (target == Target::Program && interval > AvcMuxer::MAX_INTERVAL)
                || (target == Target::Rtp
                    && (interval > i32::MAX as u64 || presentation - decode > i32::MAX as u64))
            {
                return Err(Refusal::TransportTiming);
            }
            shown.push((pts, end));
        }
        shown.sort_unstable();
        if shown.windows(2).any(|pair| pair[0].1 != pair[1].0) {
            return Err(Refusal::TransportTiming);
        }
        let begin = shown[0].0;
        let end = shown[shown.len() - 1].1;
        times.first = times.at(begin)?;
        times.duration = times.at(end)? - times.first;

        // A single normal-speed edit that only removes the offset for
        // reordering B pictures is safe. No cut, hold or pause is.
        match lane.timing.edits.as_slice() {
            [] => {}
            [Edit::Play { start, length }] if *start == begin => {
                if let Some(length) = *length {
                    let played = Exact::new(end.abs_diff(begin), lane.clock());
                    if played.is_none() || played != Exact::of_span(length) {
                        return Err(Refusal::Edits);
                    }
                }
            }
            _ => return Err(Refusal::Edits),
        }
        Ok(times)
    }

    /// Exact even if the shift from the source origin exceeds an i64.
    fn at(&self, ticks: i64) -> Result<u64, Refusal> {
        let numerator = (i128::from(ticks) - i128::from(self.origin.ticks)) * 90_000;
        let rate = i128::from(self.origin.clock.ticks_per_second());
        if numerator % rate != 0 {
            return Err(Refusal::TransportTiming);
        }
        u64::try_from(i128::from(self.lead) + numerator / rate)
            .map_err(|_| Refusal::TransportTiming)
    }

    /// PTS and DTS share an origin so that their difference is exact.
    pub(super) fn stamps(&self, packet: &Packet) -> Result<(u64, u64, u64), Refusal> {
        let pts = packet.pts.ok_or(Refusal::TransportTiming)?;
        let dts = packet.dts.ok_or(Refusal::TransportTiming)?;
        let duration = packet.duration.ok_or(Refusal::TransportTiming)?;
        let end = dts
            .checked_add_unsigned(duration)
            .ok_or(Refusal::TransportTiming)?;
        let decode = self.at(dts)?;
        Ok((self.at(pts)?, decode, self.at(end)? - decode))
    }

    pub(super) const fn caveat(&self, track: u32) -> Caveat {
        Caveat::TransportStart {
            track,
            original: self.origin,
            dts: self.lead,
            pts: self.first,
        }
    }
}
