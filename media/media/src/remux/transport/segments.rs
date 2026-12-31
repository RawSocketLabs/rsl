//! Locate byte ranges without restarting the program clock or PID counters.

use std::time::Duration;

use media_mpegts::{AvcAccessUnit, AvcMuxer, AvcPackets, Packet};
use media_types::{Clock, Segment, Segments, Span};

/// One pass in decode order after Timing has proved both timelines tile.
pub(super) struct Segmenter {
    /// Minimum interval, rounded up to the next 90 kHz tick.
    minimum: u128,

    /// Earliest presentation timestamp of the whole program.
    first: u64,

    /// Greatest presentation timestamp seen in decode order.
    latest: u64,

    /// Bytes up to the next access unit, including its predecessors' tables.
    bytes: u64,

    /// Closed segments. The next starts where the last one ended.
    layout: Segments,
}

impl Segmenter {
    const CLOCK: Clock = Clock::per_second(90_000);

    pub(super) fn new(interval: Duration, first: u64) -> Self {
        let ticks = interval.as_nanos() * u128::from(Self::CLOCK.ticks_per_second());
        Self {
            minimum: ticks.div_ceil(1_000_000_000),
            first,
            latest: first,
            bytes: 0,
            layout: Segments::default(),
        }
    }

    /// Observe the iterator before its first packet is emitted. Clock-only
    /// packets belong to the previous range so each range starts with PAT, PMT.
    //~ models rfc8216#3.2
    pub(super) fn push(&mut self, picture: AvcAccessUnit<'_>, packets: &AvcPackets<'_>) {
        if picture.random_access && picture.pts > self.latest {
            // All preceding pictures are presented before this one. They
            // fill that prefix exactly if their total duration (decode
            // time so far) equals the elapsed presentation time. Otherwise
            // a picture decoded later would have to fill a gap.
            let elapsed = picture.dts - AvcMuxer::LEAD;
            let last = self.layout.media.last().map_or(0, |s| s.end.ticks);
            if picture.pts - self.first == elapsed
                && u128::from(elapsed - last) >= self.minimum
                && let Some(before) = packets.packets_before_pat()
            {
                self.close(self.bytes + before as u64 * Packet::SIZE as u64, elapsed);
            }
        }
        self.latest = self.latest.max(picture.pts);
        self.bytes += packets.len() as u64 * Packet::SIZE as u64;
    }

    /// Include the final clock packet and the full last presentation interval.
    pub(super) fn finish(mut self, bytes: u64, duration: u64) -> Segments {
        self.close(bytes, duration);
        self.layout
    }

    fn close(&mut self, at: u64, end: u64) {
        let start = self.layout.media.last().map_or(0, |s| s.bytes.end);
        self.layout
            .media
            .push(Segment::new(start..at, Span::new(end, Self::CLOCK)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Picture numbers in presentation order for successive decode slots.
    fn ranges(order: &[u64], step: u64, interval: Duration) -> Vec<Segment> {
        let mut mux = AvcMuxer::new([66, 0xc0, 30]);
        let first = AvcMuxer::LEAD + order.iter().min().unwrap() * step;
        let mut ranges = Segmenter::new(interval, first);
        let mut count = 0;
        for (index, &shown) in order.iter().enumerate() {
            let unit = AvcAccessUnit {
                bytes: &[0, 0, 0, 1, 9, 0xf0, 1],
                dts: AvcMuxer::LEAD + index as u64 * step,
                pts: AvcMuxer::LEAD + shown * step,
                random_access: true,
            };
            let packets = mux.packets(unit).unwrap();
            ranges.push(unit, &packets);
            count += packets.count();
        }
        let bytes = count * Packet::SIZE + mux.finish().unwrap().len();
        ranges.finish(bytes as u64, order.len() as u64 * step).media
    }

    #[test]
    fn a_gap_or_an_out_of_order_picture_defers_the_cut() {
        for order in [&[2, 4, 3, 5][..], &[4, 7, 6, 5, 8]] {
            let layout = ranges(order, 3_003, Duration::ZERO);
            assert_eq!(layout.len(), 2);
            assert_eq!(layout[0].end.ticks, (order.len() as u64 - 1) * 3_003);
        }
    }

    #[test]
    fn clock_padding_closes_the_preceding_range() {
        let layout = ranges(&[0, 1], 22_500, Duration::ZERO);
        assert_eq!(layout.len(), 2);

        // PAT, PMT, picture, two clocks. The second picture has a closing PCR.
        assert_eq!(layout[0].bytes, 0..5 * 188);
        assert_eq!(layout[1].bytes, 5 * 188..9 * 188);
        assert_eq!(layout[0].end.to_duration(), Duration::from_millis(250));
    }

    #[test]
    fn the_requested_interval_is_a_lower_bound_even_between_ticks() {
        let at = |ns| ranges(&[0, 1, 2], 3_003, Duration::from_nanos(ns));
        assert_eq!(at(33_366_666).len(), 3);
        assert_eq!(at(33_366_667).len(), 2);
        assert_eq!(at(33_366_667)[0].end.ticks, 6_006);
        assert_eq!(ranges(&[0, 1], 3_003, Duration::MAX).len(), 1);
    }
}
