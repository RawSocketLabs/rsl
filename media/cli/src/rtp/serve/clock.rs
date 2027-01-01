//! The media clock starts after PLAY and stands still during PAUSE.

use std::time::Duration;

use media::rtp::SenderReport;
use rtsp::Position;

/// All inputs are offsets from the same monotonic origin.
#[derive(Default)]
pub(super) struct Clock {
    /// Playback completed before the current run.
    played: Duration,

    /// Completion time of the PLAY reply that started the current run.
    start: Option<Duration>,
}

impl Clock {
    /// Freeze at receipt of PAUSE. A keepalive or repeated PLAY during a
    /// run leaves its start unchanged, even if the reply takes time.
    pub(super) fn replied(&mut self, playing: bool, received: Duration, sent: Duration) {
        if playing {
            self.start.get_or_insert(sent);
        } else if let Some(start) = self.start.take() {
            self.played += received.saturating_sub(start);
        }
    }

    pub(super) fn elapsed(&self, now: Duration) -> Duration {
        self.played
            + self
                .start
                .map_or(Duration::ZERO, |start| now.saturating_sub(start))
    }

    /// The first presentation timestamp includes any video reordering delay.
    /// Subsequent positions follow the clock, independent of decode order.
    pub(super) fn position(&self, now: Duration, sequence: u16, first: u32, rate: u32) -> Position {
        let elapsed = self.elapsed(now);
        Position {
            elapsed,
            sequence,
            timestamp: SenderReport::rtp_at(first, rate, elapsed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_playing_advances_time_and_keepalives_do_not_restart_it() {
        let mut clock = Clock::default();
        let ms = Duration::from_millis;
        let first = u32::MAX - 899;
        let start = clock.position(ms(5000), u16::MAX, first, 90_000);
        assert_eq!(start.elapsed, Duration::ZERO);
        assert_eq!(start.timestamp, first);
        clock.replied(true, ms(5000), ms(5200));
        clock.replied(true, ms(5201), ms(5209));
        clock.replied(false, ms(5210), ms(5250));
        let resumed = clock.position(ms(8000), 0, first, 90_000);
        assert_eq!(resumed.timestamp, 0);
        assert_eq!(resumed.sequence, 0);
        assert_eq!(resumed.elapsed, ms(10));
        clock.replied(true, ms(8000), ms(8300));
        assert_eq!(clock.elapsed(ms(8320)), ms(30));
    }
}
