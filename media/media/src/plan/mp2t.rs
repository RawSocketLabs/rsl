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
        send: impl FnMut(Duration, &rtp::Prepared<'_>) -> io::Result<()>,
    ) -> Result<(), Error> {
        let failed = |kind| Error::new(Action::Stream, self.from.name(), kind);
        let (Container::MpegTs, Some(Prepared::Copied(spool))) = (&self.to, &self.prepared) else {
            return Err(failed(ErrorKind::Mp2tPlan));
        };
        let limit = Mp2t::capacity(usize::from(datagram_bytes)) * Packet::SIZE;
        if limit == 0 {
            return Err(failed(ErrorKind::Mp2tBudget(datagram_bytes)));
        }

        let source = self.from.open().map_err(failed)?;
        deliver(
            spool,
            self.result().size(),
            sender,
            initial_timestamp,
            limit,
            send,
        )
        .map_err(failed)?;
        self.from.check(&source).map_err(failed)
    }
}

/// Scan ahead with an independent cursor. Even a very large interval
/// requires just two read buffers and reusable payload and datagram buffers.
fn deliver(
    spool: &Spool,
    size: u64,
    sender: &mut Sender,
    initial_timestamp: u32,
    limit: usize,
    mut send: impl FnMut(Duration, &rtp::Prepared<'_>) -> io::Result<()>,
) -> Result<(), ErrorKind> {
    let mut scan = BufReader::with_capacity(super::BUFFER, spool.read());
    let mut packets = BufReader::with_capacity(super::BUFFER, spool.read());
    let mut cursor = 0;
    let mut next = || next_clock(&mut scan, &mut cursor, size);
    let mut clock = Clock::new(next()?, next()?).ok_or(ErrorKind::Mp2tClock(0))?;
    let mut payload = vec![0; limit];
    let mut out = Vec::with_capacity(limit + rtp::Header::SIZE);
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
        let group = Mp2t::new(initial_timestamp.wrapping_add(ticks), &payload[..n])?;
        let pending = group.prepare(sender, &mut out)?;
        send(due, &pending)?;
        pending.sent();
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
