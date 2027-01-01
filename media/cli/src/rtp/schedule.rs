//! One sender and one provisioned receiver. All times are offsets from
//! the first datagram. No reads of the system clock or random generator.

use std::time::Duration;

/// Abort a stalled stream instead of catching up indefinitely at line rate.
const MAX_LATE: Duration = Duration::from_millis(100);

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

    /// The sender is too far behind the delivery schedule.
    Late,
}

/// One active source with a fixed report size and no membership changes.
pub(super) struct Schedule {
    /// Start of the current reporting interval.
    base: Duration,

    /// Randomized delay after the last report or resumption of media.
    delay: Duration,

    /// How many reports can still include the most recent RTP send.
    remaining: u8,
}

impl Schedule {
    pub(super) fn new(random: u32) -> Self {
        Self {
            base: Duration::ZERO,
            delay: interval(true, random),
            remaining: 0,
        }
    }

    /// A sender report may cover media since the previous report or the
    /// one before it. After both, RR has zero bandwidth in this session.
    /// Count only datagrams that the socket accepted.
    //~ models rfc3550#6.4
    pub(super) fn sent(&mut self, elapsed: Duration) {
        if self.remaining == 0 {
            self.base = elapsed;
        }
        self.remaining = 2;
    }

    pub(super) fn action(&self, elapsed: Duration, due: Duration) -> Action {
        let next = self.base.saturating_add(self.delay);
        if elapsed.saturating_sub(due) > MAX_LATE {
            Action::Late
        } else if self.remaining > 0 && elapsed >= next {
            Action::Report
        } else if elapsed >= due {
            Action::Media
        } else {
            let wake = if self.remaining > 0 {
                due.min(next)
            } else {
                due
            };
            Action::Wait(wake.saturating_sub(elapsed))
        }
    }

    /// How many sender reports can still include the last media packet.
    pub(super) const fn reports_left(&self) -> u8 {
        self.remaining
    }

    /// Reschedule from the actual send, coalescing missed reports.
    pub(super) fn reported(&mut self, elapsed: Duration, random: u32) {
        self.remaining -= 1;
        self.base = elapsed;
        self.delay = interval(false, random);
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
    fn a_long_final_picture_puts_bye_on_the_second_report() {
        let middle = 1 << 31;
        let mut schedule = Schedule::new(middle);
        let ms = Duration::from_millis;
        let end = ms(20_000);
        schedule.sent(Duration::ZERO);
        assert_eq!(schedule.reports_left(), 2);
        assert_eq!(schedule.action(ms(2500), end), Action::Report);
        schedule.reported(ms(2500), middle);
        assert_eq!(schedule.action(ms(7500), end), Action::Report);
        assert_eq!(schedule.reports_left(), 1);
        schedule.reported(ms(7500), middle);
        assert_eq!(schedule.reports_left(), 0);
        assert_eq!(schedule.action(ms(7500), end), Action::Wait(ms(12_500)));
        assert_eq!(schedule.action(ms(19_999), end), Action::Wait(ms(1)));
        assert_eq!(schedule.action(end, end), Action::Media);
    }

    #[test]
    fn two_reports_exhaust_the_last_send_until_media_resumes() {
        let middle = 1 << 31;
        let mut schedule = Schedule::new(middle);
        let due = Duration::from_secs(20);
        assert_eq!(schedule.action(Duration::ZERO, due), Action::Wait(due));

        schedule.sent(Duration::ZERO);
        for ms in [2500, 7500] {
            let now = Duration::from_millis(ms);
            assert_eq!(schedule.action(now, due), Action::Report);
            schedule.reported(now, middle);
        }
        for ms in [7500, 12_500, 17_500] {
            let now = Duration::from_millis(ms);
            assert_eq!(
                schedule.action(now, due),
                Action::Wait(due.checked_sub(now).unwrap())
            );
        }
        assert_eq!(schedule.action(due, due), Action::Media);

        // Only confirmation starts a new regular interval. Another packet
        // during that interval must leave its deadline in place.
        schedule.sent(due);
        schedule.sent(Duration::from_secs(23));
        let next = Duration::from_secs(25);
        assert_eq!(schedule.action(next, next), Action::Report);
    }

    #[test]
    fn a_report_precedes_simultaneous_media_and_late_wakeups_do_not_burst() {
        let middle = 1 << 31;
        let mut schedule = Schedule::new(middle);
        schedule.sent(Duration::ZERO);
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

        schedule.sent(due);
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
