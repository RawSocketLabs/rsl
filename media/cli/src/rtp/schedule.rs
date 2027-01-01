//! One sender and one provisioned receiver. All times are offsets from
//! the first datagram. No reads of the system clock or random generator.

use std::time::Duration;

/// Abort a stalled stream instead of catching up indefinitely at line rate.
pub(super) const MAX_LATE: Duration = Duration::from_millis(100);

/// Sender bandwidth in bits per second. The receiver has no RTCP bandwidth.
/// With a 16-byte CNAME, a report takes 56 bytes plus at most 48 for UDP
/// and base IP headers. Even over IPv6 this takes 1.04 seconds at this rate,
/// below both minima in RFC 3550 §6.3.1.
//~ models rfc3556#2
pub(super) const SENDER_BPS: u32 = 800;

/// What to do with the next pending RTP datagram.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    /// Wait before checking both deadlines again.
    Wait(Duration),

    /// Send one RTCP report with counts from earlier packets.
    Report,

    /// Send the pending RTP datagram.
    Media,

    /// The sender is too far behind the program clock.
    Late,
}

/// One active source with a fixed report size and no membership changes.
pub(super) struct Schedule {
    /// Deadline of the next compound sender report.
    next: Duration,
}

impl Schedule {
    pub(super) fn new(random: u32) -> Self {
        Self {
            next: interval(true, random),
        }
    }

    pub(super) fn action(&self, elapsed: Duration, due: Duration) -> Action {
        if elapsed.saturating_sub(due) > MAX_LATE {
            Action::Late
        } else if elapsed >= self.next {
            Action::Report
        } else if elapsed >= due {
            Action::Media
        } else {
            Action::Wait(due.min(self.next).saturating_sub(elapsed))
        }
    }

    /// Reschedule from the actual send, coalescing missed reports.
    pub(super) fn reported(&mut self, elapsed: Duration, random: u32) {
        self.next = elapsed.saturating_add(interval(false, random));
    }
}

/// One-way unicast omits timer reconsideration and the associated
/// compensation. Vary the initial 2.5 s and subsequent 5 s by [0.5, 1.5).
//~ models rfc3550#6.3
fn interval(initial: bool, random: u32) -> Duration {
    let micros = if initial { 2_500_000 } else { 5_000_000 };
    Duration::from_micros(micros / 2 + ((micros * u64::from(random)) >> 32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sender_bandwidth_allows_the_fixed_minima() {
        let bits = (56 + 48) * 8;
        assert!(
            Duration::from_millis(bits * 1000 / u64::from(SENDER_BPS))
                < Duration::from_millis(2500)
        );
        assert_eq!(interval(true, 0), Duration::from_millis(1250));
        assert_eq!(interval(true, u32::MAX), Duration::from_micros(3_749_999));
        assert_eq!(interval(false, 0), Duration::from_millis(2500));
        assert_eq!(interval(false, u32::MAX), Duration::from_micros(7_499_999));
    }

    #[test]
    fn a_report_precedes_simultaneous_media_and_late_wakeups_do_not_burst() {
        let middle = 1 << 31;
        let mut schedule = Schedule::new(middle);
        let due = Duration::from_millis(2500);
        assert_eq!(schedule.action(Duration::ZERO, due), Action::Wait(due));
        assert_eq!(schedule.action(due, due), Action::Report);
        schedule.reported(due, middle);
        assert_eq!(schedule.action(due, due), Action::Media);
        assert_eq!(schedule.action(due + MAX_LATE, due), Action::Media);
        assert_eq!(
            schedule.action(due + MAX_LATE + Duration::from_nanos(1), due),
            Action::Late
        );

        let late = Duration::from_secs(50);
        assert_eq!(schedule.action(late, due), Action::Late);
        assert_eq!(schedule.action(late, late), Action::Report);
        schedule.reported(late, middle);
        assert_eq!(schedule.action(late, late), Action::Media);
        assert_eq!(
            schedule.action(late, late + Duration::from_secs(6)),
            Action::Wait(Duration::from_secs(5))
        );
    }
}
