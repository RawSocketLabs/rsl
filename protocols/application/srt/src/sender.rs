//! Single-direction live delivery. All times use the caller's clock.

#[cfg(test)]
mod tests;

use core::num::NonZeroU32;
use core::time::Duration;

use crate::caller::timestamp;
use crate::window::Window;
use crate::{Ack, Connection, Error, Header, Packet, control};

const KEEP_ALIVE: Duration = Duration::from_secs(1);

/// Pacing in the fixed maximum bandwidth mode of live congestion control.
/// The application also keeps the original media schedule.
//~ models ietf-sharabayko-srt#5.1.1
//~ models ietf-sharabayko-srt#5.1.2
struct Pacing {
    /// SRT bytes per second, including the SRT header.
    bandwidth: u32,

    /// Moving average payload size in eighths of a byte.
    average: u64,

    /// Earliest time for new or retransmitted data.
    next: Duration,
}

impl Pacing {
    fn record(&mut self, now: Duration, bytes: usize) {
        self.average = (7 * self.average) / 8 + bytes as u64;
        let size = self.average + 8 * Packet::HEADER_LEN as u64;
        let nanos = (size * 1_000_000_000).div_ceil(8 * u64::from(self.bandwidth));
        self.next = now.saturating_add(Duration::from_nanos(nanos));
    }
}

/// Feedback freshness at one cumulative position. Small ACKs do not
/// carry a serial, so compare peer timestamps across both layouts.
#[derive(Clone, Copy)]
struct Report {
    /// Wrapping peer clock in microseconds.
    time: u32,

    /// A full ACK can disambiguate equal timestamps.
    serial: Option<u32>,
}

impl Report {
    fn newer_than(self, old: Self) -> bool {
        let elapsed = self.time.wrapping_sub(old.time);
        if elapsed != 0 {
            return elapsed < (1 << 31);
        }
        match (self.serial, old.serial) {
            (Some(new), Some(previous)) => {
                let delta = new.wrapping_sub(previous) & 0x7fff_ffff;
                delta != 0 && delta < (1 << 30)
            }
            (Some(_), None) => true,
            _ => false,
        }
    }
}

/// Retransmission timer in microseconds, independent of media pacing.
//~ models ietf-sharabayko-srt#4.10
//~ models ietf-sharabayko-srt#5.1.2
struct Recovery {
    /// Smoothed round-trip estimate.
    rtt: u64,

    /// Smoothed absolute deviation.
    variation: u64,

    /// Successive timeouts without acknowledgment progress.
    timeouts: u32,
}

impl Recovery {
    fn sample(&mut self, micros: u32) {
        let sample = u64::from(micros);
        self.rtt = (7 * self.rtt + sample) / 8;
        self.variation = (3 * self.variation + self.rtt.abs_diff(sample)) / 4;
    }

    fn interval(&self) -> Duration {
        let base = Duration::from_micros(self.rtt + 4 * self.variation + 20_000);
        if self.timeouts == 0 {
            base
        } else {
            base.saturating_mul(self.timeouts.saturating_add(1))
                .saturating_add(Duration::from_millis(10))
        }
    }
}

/// Live SRT message sender with bounded storage for unacknowledged packets.
///
/// Send each returned packet once, aborting on a transport failure. Service
/// [`Self::receive`] while waiting for input and [`Self::poll`] at each
/// [`Self::deadline`]. Supply monotonic time since the start of the call.
pub struct Sender {
    /// Negotiated IDs, latency and bounds.
    connection: Connection,

    /// Outstanding packets and pending retransmission requests.
    window: Window,

    /// Advertised receiver space, before applying the flight cap.
    credit: u32,

    /// Freshest flow credit report at the current cumulative position.
    last_ack: Option<Report>,

    /// Smoothed timing and backoff for missing feedback.
    recovery: Recovery,

    /// Last emitted packet of any type, for idle keep-alives.
    last_output: Duration,

    /// Last original message, for draining the receiver before shutdown.
    last_data: Option<Duration>,

    /// A shared budget for data and retransmissions.
    pacing: Pacing,
}

impl Connection {
    /// `libSRT` expects a padding word even on controls with no fields.
    fn signal(&self, now: Duration, kind: u16, info: u32) -> Packet<'static> {
        Packet::control(kind, info, timestamp(now), self.peer, &[0; 4])
    }

    /// Start live transmission with the default fixed 1 Gbit/s ceiling.
    /// The caller supplies a media schedule and may lower the ceiling with
    /// [`Sender::with_bandwidth`].
    #[must_use]
    pub fn sender(self) -> Sender {
        Sender {
            connection: self,
            window: Window::new(self.initial),
            credit: self.window,
            last_ack: None,
            recovery: Recovery {
                rtt: 100_000,
                variation: 50_000,
                timeouts: 0,
            },
            last_output: Duration::ZERO,
            last_data: None,
            pacing: Pacing {
                bandwidth: 125_000_000,
                average: self.payload_limit as u64 * 8,
                next: Duration::ZERO,
            },
        }
    }
}

impl Sender {
    /// Set a fixed ceiling in SRT bytes per second for live congestion control.
    #[must_use]
    pub fn with_bandwidth(mut self, bytes_per_second: NonZeroU32) -> Self {
        self.pacing.bandwidth = bytes_per_second.get();
        self
    }

    /// Number of original messages waiting for cumulative acknowledgment.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.window.len()
    }

    /// Earliest time to submit another message. If there is no credit or a
    /// repair is queued, handle feedback and timers before trying again.
    #[must_use]
    pub fn send_at(&self) -> Option<Duration> {
        let limit = self.connection.window.min(self.credit);
        (self.in_flight() < limit as usize && !self.window.has_repairs())
            .then_some(self.pacing.next)
    }

    /// Earliest time to call [`Self::poll`], even if no new media is ready.
    #[must_use]
    pub fn deadline(&self) -> Duration {
        let idle = self.last_output.saturating_add(KEEP_ALIVE);
        let Some(first) = self.window.oldest() else {
            return idle;
        };
        let retry = if self.window.has_repairs() {
            self.pacing.next
        } else {
            self.retry_at(first.sent).max(self.pacing.next)
        };
        idle.min(retry)
            .min(first.submitted.saturating_add(self.retention()))
    }

    /// Allow one early probe after an idle half-latency interval. The
    /// last packet has no successor that could expose a sequence gap.
    fn retry_at(&self, sent: Duration) -> Duration {
        let due = sent.saturating_add(self.recovery.interval());
        if self.recovery.timeouts != 0 {
            return due;
        }
        let last = self.last_data.unwrap_or(sent).max(sent);
        let silence = (self.connection.latency / 2).max(Duration::from_millis(20));
        due.min(last.saturating_add(silence))
    }

    /// Submit a single message when its media time arrives. Returns `None`
    /// without consuming it while flow control, repairs or pacing take priority.
    /// The returned packet borrows a copy retained for possible retransmission.
    ///
    /// # Errors
    /// Rejects empty or oversized messages, expired delivery and allocation failure.
    //~ models ietf-sharabayko-srt#7.1
    pub fn send(&mut self, now: Duration, payload: &[u8]) -> Result<Option<Packet<'_>>, Error> {
        let limit = self.connection.payload_limit;
        if payload.is_empty() || payload.len() > limit {
            return Err(Error::Payload {
                bytes: payload.len(),
                limit,
            });
        }
        self.check_deadline(now)?;
        if self.send_at().is_none_or(|at| now < at) {
            return Ok(None);
        }
        let message = self.window.push(now, payload)?;
        self.last_data = Some(now);
        self.last_output = now;
        self.pacing.record(now, payload.len());
        Ok(Some(message.packet(self.connection.peer, false)))
    }

    /// Apply feedback from the connected listener. Send any returned ACKACK
    /// immediately. Ignore damaged, unrelated, stale and impossible feedback.
    ///
    /// # Errors
    /// Expiry, shutdown or a peer error ends the session. Queue growth can fail.
    //~ models ietf-sharabayko-srt#4.8
    pub fn receive(
        &mut self,
        now: Duration,
        packet: &Packet<'_>,
    ) -> Result<Option<Packet<'static>>, Error> {
        if packet.destination != self.connection.local {
            return Ok(None);
        }
        self.check_deadline(now)?;
        let Header::Control {
            kind,
            subtype: 0,
            info,
        } = packet.header
        else {
            return Ok(None);
        };
        match kind {
            control::ACK => {
                let Ok(ack) = Ack::decode(packet.payload) else {
                    return Ok(None);
                };
                if !matches!(ack, Ack::Full { .. }) && info != 0 {
                    return Ok(None);
                }
                let before = self.in_flight();
                if !self.window.acknowledge(ack.next_sequence()) {
                    // A faster light ACK can overtake a full one. Answer the
                    // recent full ACK without reviving stale measurements.
                    if matches!(ack, Ack::Full { .. })
                        && self
                            .window
                            .retired(ack.next_sequence(), self.connection.window)
                    {
                        self.last_output = now;
                        return Ok(Some(self.connection.signal(now, control::ACK_ACK, info)));
                    }
                    return Ok(None);
                }
                let released = before - self.in_flight();
                if released > 0 {
                    self.recovery.timeouts = 0;
                    self.last_ack = None;
                }
                match ack {
                    Ack::Light(_) => {
                        self.credit = self
                            .credit
                            .saturating_sub(u32::try_from(released).unwrap_or(u32::MAX));
                    }
                    Ack::Small(m)
                    | Ack::Full {
                        measurements: m, ..
                    } => {
                        let report = Report {
                            time: packet.timestamp,
                            serial: matches!(ack, Ack::Full { .. }).then_some(info),
                        };
                        if self.last_ack.is_none_or(|last| report.newer_than(last)) {
                            self.credit = m.available;
                            self.recovery.sample(m.rtt);
                            self.last_ack = Some(report);
                        }
                    }
                }
                if matches!(ack, Ack::Full { .. }) {
                    self.last_output = now;
                    return Ok(Some(self.connection.signal(now, control::ACK_ACK, info)));
                }
            }
            control::NAK if info == 0 => self.window.losses(packet.payload)?,
            control::SHUTDOWN if info == 0 && empty(packet.payload) => return Err(Error::Shutdown),
            control::PEER_ERROR if empty(packet.payload) => return Err(Error::Peer(info)),
            _ => {}
        }
        Ok(None)
    }

    /// Emit the next due repair or keep-alive. Poll again at [`Self::deadline`].
    /// Retransmission preserves the original timestamp and both identifiers.
    ///
    /// # Errors
    /// Returns [`Error::Expired`] when no progress was made within the send
    /// buffer's retention time. Abort this transfer on expiry.
    //~ models ietf-sharabayko-srt#3.2.3
    //~ models ietf-sharabayko-srt#4.8.2
    pub fn poll(&mut self, now: Duration) -> Result<Option<Packet<'_>>, Error> {
        self.check_deadline(now)?;
        if now >= self.pacing.next {
            let timed_out = !self.window.has_repairs()
                && self
                    .window
                    .oldest()
                    .is_some_and(|first| now >= self.retry_at(first.sent));
            if let Some(message) = self.window.repair(now, timed_out) {
                if timed_out {
                    self.recovery.timeouts = self.recovery.timeouts.saturating_add(1);
                }
                self.last_output = now;
                let packet = message.packet(self.connection.peer, true);
                self.pacing.record(now, packet.payload.len());
                return Ok(Some(packet));
            }
        }
        if now.saturating_sub(self.last_output) >= KEEP_ALIVE {
            self.last_output = now;
            return Ok(Some(self.connection.signal(now, control::KEEP_ALIVE, 0)));
        }
        Ok(None)
    }

    /// After the last input, wait for all acknowledgments and the listener's
    /// delivery delay. `None` means that feedback is still outstanding.
    /// This is an earliest close time, not proof of playback.
    #[must_use]
    pub fn drain_at(&self) -> Option<Duration> {
        (self.in_flight() == 0).then(|| {
            self.last_data.map_or(Duration::ZERO, |at| {
                at.saturating_add(self.connection.latency)
            })
        })
    }

    /// Close the session after draining, or abort it explicitly.
    //~ models ietf-sharabayko-srt#3.2.7
    #[must_use]
    pub fn shutdown(self, now: Duration) -> Packet<'static> {
        self.connection.signal(now, control::SHUTDOWN, 0)
    }

    /// Use the live sender retention interval as an explicit error boundary.
    //~ models ietf-sharabayko-srt#4.6
    fn retention(&self) -> Duration {
        (self.connection.latency * 5 / 4).max(Duration::from_secs(1))
    }

    fn check_deadline(&self, now: Duration) -> Result<(), Error> {
        if self
            .window
            .oldest()
            .is_some_and(|p| now.saturating_sub(p.submitted) >= self.retention())
        {
            return Err(Error::Expired);
        }
        Ok(())
    }
}

/// Some peers send a single zero padding word for an empty control field.
fn empty(bytes: &[u8]) -> bool {
    bytes.is_empty() || bytes == [0; 4]
}
