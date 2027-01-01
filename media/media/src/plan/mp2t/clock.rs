//! Delivery times for an uninterrupted single-program transport stream.

use std::time::Duration;

use media_mpegts::ClockReference;

/// PCR refers to the byte containing the final bit of the 33-bit base.
/// The transport header, adaptation length, flags and four base bytes precede it.
const BASE_END: u64 = 10;

/// A program clock sample from the muxer's video PID.
#[derive(Clone, Copy, Debug)]
pub(super) struct Anchor {
    /// Offset of the packet's sync byte, ten bytes before the sample.
    pub packet: u64,

    /// PCR in 27 MHz ticks, before unwrapping.
    pub ticks: u64,
}

/// The line between successive clock samples, and the time of byte zero
/// extrapolated from the first such line. Every time is computed from byte
/// positions, with no cumulative rounding from previous datagrams.
#[derive(Debug)]
//~ models itu-t-h222-0#2.4.2.3
pub(super) struct Clock {
    /// First sample of the current interval.
    left: Anchor,

    /// End sample. Its packet starts while this interval still applies.
    right: Anchor,

    /// Whole 27 MHz ticks from the first PCR to the current left PCR.
    elapsed: u64,

    /// Ticks in this interval, including a possible PCR wrap.
    delta: u64,

    /// Time from byte zero to the first PCR in ticks, as a fraction.
    lead: (u128, u128),
}

impl Clock {
    pub(super) fn new(left: Anchor, right: Anchor) -> Option<Self> {
        let delta = interval(left, right)?;
        let prefix = left.packet.checked_add(BASE_END)?;
        let lead = (
            u128::from(prefix) * u128::from(delta),
            u128::from(right.packet - left.packet),
        );
        Some(Self {
            left,
            right,
            elapsed: 0,
            delta,
            lead,
        })
    }

    pub(super) fn advance(&mut self, next: Anchor) -> Option<()> {
        let delta = interval(self.right, next)?;
        self.elapsed = self.elapsed.checked_add(self.delta)?;
        self.left = self.right;
        self.right = next;
        self.delta = delta;
        Some(())
    }

    /// Start a new datagram at each clock packet, including clock-only ones.
    pub(super) fn boundary(&self, at: u64) -> u64 {
        if at < self.left.packet {
            self.left.packet
        } else {
            self.right.packet
        }
    }

    /// Offset from byte zero, as an absolute deadline and a wrapping RTP
    /// timestamp offset. Round down independently to nanoseconds and 90 kHz.
    pub(super) fn at(&self, at: u64) -> Option<(Duration, u32)> {
        if at > self.right.packet {
            return None;
        }
        let span = u128::from(self.right.packet - self.left.packet);
        let delta = u128::from(self.delta);

        // A thousandth of a 27 MHz tick divides both output units exactly.
        // Include the initial PAT and PMT at the first interval's rate.
        let scaled = if self.elapsed == 0 {
            u128::from(at) * delta * 1000 / span
        } else {
            let within = at.checked_sub(self.left.packet)?.checked_sub(BASE_END)?;
            let (lead, base) = self.lead;
            let fraction = (u128::from(within) * delta).checked_mul(base)?;
            let sum = lead.checked_mul(span)?.checked_add(fraction)?;
            let partial = sum.checked_mul(1000)? / (base * span);
            (u128::from(self.elapsed) * 1000).checked_add(partial)?
        };
        let nanos = u64::try_from(scaled / 27).ok()?;
        let ticks = u32::try_from((scaled / 300_000) & u128::from(u32::MAX)).ok()?;
        Some((Duration::from_nanos(nanos), ticks))
    }
}

/// This writer emits PCRs at intervals of at most 100 ms.
//~ models itu-t-h222-0#2.7.2
fn interval(left: Anchor, right: Anchor) -> Option<u64> {
    if left.packet >= right.packet
        || left.ticks >= ClockReference::PERIOD
        || right.ticks >= ClockReference::PERIOD
    {
        return None;
    }
    let delta = (right.ticks + ClockReference::PERIOD - left.ticks) % ClockReference::PERIOD;
    (1..=2_700_000).contains(&delta).then_some(delta)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(index: u64, ticks: u64) -> Anchor {
        Anchor {
            packet: index * 188,
            ticks,
        }
    }

    #[test]
    fn a_sync_byte_uses_the_rate_before_its_clock_reference() {
        // First interval is one tick per byte, second is 600 ticks per byte.
        let mut clock = Clock::new(point(2, 17), point(5, 581)).unwrap();
        assert_eq!(clock.boundary(0), 2 * 188);
        assert_eq!(clock.at(0), Some((Duration::ZERO, 0)));
        assert_eq!(
            clock.at(5 * 188),
            Some((Duration::from_nanos(940_000 / 27), 3))
        );
        clock.advance(point(7, 581 + 376 * 600)).unwrap();
        let ticks = 950 + 178 * 600;
        assert_eq!(
            clock.at(6 * 188),
            Some((Duration::from_nanos(ticks * 1000 / 27), 359))
        );
        assert_eq!(clock.boundary(6 * 188), 7 * 188);
    }

    #[test]
    fn one_rtp_tick_survives_rounding_the_deadline_to_nanoseconds() {
        let clock = Clock::new(point(2, 0), point(3, 300)).unwrap();
        assert_eq!(clock.at(188), Some((Duration::from_nanos(11_111), 1)));
    }

    #[test]
    fn pcr_wrap_and_fractional_lead_do_not_accumulate_per_packet_error() {
        let mut clock = Clock::new(point(2, ClockReference::PERIOD - 1), point(5, 0)).unwrap();
        let target = clock.at(5 * 188).unwrap();
        assert_eq!(target, (Duration::from_nanos(61), 0));
        clock.advance(point(8, 1)).unwrap();
        // 8/3 ticks, including the exact 386/564 tick lead.
        assert_eq!(clock.at(8 * 188), Some((Duration::from_nanos(98), 0)));
        let mut clock = Clock::new(point(2, 0), point(3, 2_700_000)).unwrap();
        for n in 4..=500_000 {
            clock.advance(point(n, (n - 2) * 2_700_000)).unwrap();
        }
        let (due, stamp) = clock.at(500_000 * 188).unwrap();
        assert_eq!(due, Duration::from_secs(50_000));
        assert_eq!(stamp, 205_032_704);
    }

    #[test]
    fn unusable_clock_pairs_preserve_the_last_interval() {
        let mut clock = Clock::new(point(2, 0), point(3, 600)).unwrap();
        let before = clock.at(564);
        for next in [
            point(3, 601),
            point(4, 599),
            point(4, 600),
            point(4, 2_700_601),
            point(4, ClockReference::PERIOD),
        ] {
            assert!(clock.advance(next).is_none());
            assert_eq!(clock.at(564), before);
        }
        assert!(clock.at(565).is_none());
    }
}
