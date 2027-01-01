//! Scheduled delivery of a prepared single-program AVC transport stream.

mod clock;

use std::io::{self, BufReader, Read};
use std::time::Duration;

use media_mpegts::{AvcMuxer, Packet};
use rtp::{Mp2t, Sender};

use self::clock::{Anchor, Clock};
use super::Prepared;
use crate::origin::Spool;
use crate::{Action, Container, Error, ErrorKind, Plan};

impl Plan<Container> {
    /// Deliver a [prepared transport stream](Container::MpegTs) as RTP/AVP
    /// payload type 33. Each call to `send` receives the time since the
    /// start of delivery and a borrowed [`rtp::Prepared`] datagram. The
    /// caller supplies the clock, waits and transport. Return success only
    /// after sending all of [`rtp::Prepared::bytes`].
    ///
    /// `datagram_bytes` includes the RTP header and excludes UDP and IP.
    /// For example, 1328 fits seven transport packets. A group ends before
    /// each new program clock reference. Times use all bytes between
    /// references, including tables and stuffing. The initial tables use
    /// the first interval's rate. Times are rounded down independently to
    /// nanoseconds for the callback and 90 kHz for the RTP timestamp.
    ///
    /// Choose the source, sequence and initial timestamp independently at
    /// random for a real session. Reusing a sender requires a continuous
    /// RTP clock, including ordinary timestamp wrap. For a restart with a
    /// new clock, choose a fresh SSRC. This method sets no marker bits.
    /// Here the caller collects data in memory.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// use media::{Container, Kind, rtp};
    ///
    /// let plan = media::open("talk.mp4")?.only(Kind::Video).plan_as(Container::MpegTs)?;
    /// let mut sender = rtp::Sender::new(42, 1234);
    /// let mut packets = Vec::new();
    /// plan.send_mp2t(&mut sender, 9000, 1328, |due, packet| {
    ///     packets.push((due, packet.bytes().to_vec()));
    ///     Ok(())
    /// })?;
    /// assert!(packets[0].0.is_zero());
    /// assert_eq!(rtp::Packet::decode(&packets[0].1)?.header.timestamp, 9000);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// If the plan is for another container, the budget is below 200 bytes,
    /// the source changed, or reading, timing or sending fails. Earlier
    /// datagrams may have been sent. Only successful callbacks advance the
    /// sender. Another call starts again at the beginning of the stream.
    pub fn send_mp2t(
        &self,
        sender: &mut Sender,
        initial_timestamp: u32,
        datagram_bytes: u16,
        mut send: impl FnMut(Duration, &rtp::Prepared<'_>) -> io::Result<()>,
    ) -> Result<(), Error> {
        let limit = Mp2t::capacity(usize::from(datagram_bytes)) * Packet::SIZE;
        let mut out = Vec::with_capacity(limit + rtp::Header::SIZE);
        self.scheduled_transport(
            limit,
            ErrorKind::Mp2tBudget(datagram_bytes),
            |due, ticks, bytes| {
                let group = Mp2t::new(initial_timestamp.wrapping_add(ticks), bytes)?;
                let pending = group.prepare(sender, &mut out)?;
                send(due, &pending)?;
                pending.sent();
                Ok(())
            },
        )
    }

    /// Deliver groups of complete MPEG-TS packets on the program clock.
    /// The callback receives elapsed time from the first byte and unframed
    /// transport bytes. Supply your own clock, wait and transport. Use
    /// [`Self::send_mp2t`] for RTP headers and sequence tracking.
    ///
    /// `payload_bytes` counts only transport bytes. Each group fits within
    /// this limit, starts with a sync byte and ends before a new program
    /// clock reference. For example, 1316 fits seven 188-byte packets.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # std::env::set_current_dir("tests/clips")?;
    /// use media::{Container, Kind};
    ///
    /// let plan = media::open("talk.mp4")?.only(Kind::Video).plan_as(Container::MpegTs)?;
    /// let mut stream = Vec::new();
    /// plan.send_mpeg_ts(1316, |due, bytes| {
    ///     if stream.is_empty() {
    ///         assert!(due.is_zero());
    ///     }
    ///     assert_eq!(bytes.len() % 188, 0);
    ///     stream.extend_from_slice(bytes);
    ///     Ok(())
    /// })?;
    /// assert_eq!(stream.len() as u64, plan.result().size());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// Requires a prepared MPEG-TS plan and at least 188 payload bytes.
    /// The source is checked before and after delivery. If it changes
    /// during a callback, all groups may already have been sent when the
    /// change is reported. Clock, read or callback errors stop delivery
    /// immediately. Another call starts at the first group.
    pub fn send_mpeg_ts(
        &self,
        payload_bytes: u16,
        mut send: impl FnMut(Duration, &[u8]) -> io::Result<()>,
    ) -> Result<(), Error> {
        let limit = usize::from(payload_bytes) / Packet::SIZE * Packet::SIZE;
        self.scheduled_transport(
            limit,
            ErrorKind::TransportBudget(payload_bytes),
            |due, _, bytes| Ok(send(due, bytes)?),
        )
    }

    /// Apply the same plan and source guards to both delivery methods.
    fn scheduled_transport(
        &self,
        limit: usize,
        too_small: ErrorKind,
        send: impl FnMut(Duration, u32, &[u8]) -> Result<(), ErrorKind>,
    ) -> Result<(), Error> {
        let failed = |kind| Error::new(Action::Stream, self.from.name(), kind);
        let (Container::MpegTs, Some(Prepared::Copied(spool))) = (&self.to, &self.prepared) else {
            return Err(failed(ErrorKind::Mp2tPlan));
        };
        if limit == 0 {
            return Err(failed(too_small));
        }

        let source = self.from.open().map_err(failed)?;
        deliver(spool, self.result().size(), limit, send).map_err(failed)?;
        self.from.check(&source).map_err(failed)
    }
}

/// Scan ahead with an independent cursor. Even a very large interval
/// requires just two read buffers and one reusable payload buffer.
fn deliver(
    spool: &Spool,
    size: u64,
    limit: usize,
    mut send: impl FnMut(Duration, u32, &[u8]) -> Result<(), ErrorKind>,
) -> Result<(), ErrorKind> {
    let mut scan = BufReader::with_capacity(super::BUFFER, spool.read());
    let mut packets = BufReader::with_capacity(super::BUFFER, spool.read());
    let mut cursor = 0;
    let mut next = || next_clock(&mut scan, &mut cursor, size);
    let mut clock = Clock::new(next()?, next()?).ok_or(ErrorKind::Mp2tClock(0))?;
    let mut payload = vec![0; limit];
    let mut at = 0;
    while at < size {
        // A clock sample is inside its packet. Time the sync byte using
        // the preceding interval, then group data using the next one.
        let (due, ticks) = clock.at(at).ok_or(ErrorKind::Mp2tClock(at))?;
        let mut end = clock.boundary(at);
        if at == end {
            if size - at == Packet::SIZE as u64 {
                end = size;
            } else {
                clock.advance(next()?).ok_or(ErrorKind::Mp2tClock(at))?;
                end = clock.boundary(at);
            }
        }
        let n = usize::try_from(end - at).map_or(limit, |n| n.min(limit));
        packets.read_exact(&mut payload[..n])?;
        send(due, ticks, &payload[..n])?;
        at += n as u64;
    }
    Ok(())
}

fn next_clock(input: &mut impl Read, at: &mut u64, size: u64) -> Result<Anchor, ErrorKind> {
    let mut bytes = [0; Packet::SIZE];
    while size - *at >= Packet::SIZE as u64 {
        let position = *at;
        input.read_exact(&mut bytes)?;
        *at += Packet::SIZE as u64;
        let packet = Packet::read(&bytes).map_err(|_| ErrorKind::Mp2tClock(position))?;
        if packet.damaged() || packet.scrambling() != 0 {
            return Err(ErrorKind::Mp2tClock(position));
        }
        if let Some(field) = packet.adaptation() {
            if field.discontinuity() {
                return Err(ErrorKind::Mp2tClock(position));
            }
            if let Some(pcr) = field.pcr {
                if packet.pid() != AvcMuxer::VIDEO_PID {
                    return Err(ErrorKind::Mp2tClock(position));
                }
                return Ok(Anchor {
                    packet: position,
                    ticks: pcr.ticks(),
                });
            }
        }
    }
    Err(ErrorKind::Mp2tClock(*at))
}
