//! One reader and one writer on the same thread. Keep a pending packet
//! borrowed until the socket has accepted its entire interleaved frame.

use std::error::Error;
use std::io::{self, ErrorKind, IoSlice, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant, SystemTime};

use media::Caveat;
use media::rtp::{Prepared, Sender};
use rtsp::{Channels, Decoder, Frame, Item, Playback, State};

use super::super::report::{Control, jitter};
use super::super::schedule::{Action, Schedule};
use super::clock::Clock;
use super::{Stream, random};

const IDLE: Duration = Duration::from_secs(60);
const WRITE_LIMIT: Duration = Duration::from_secs(5);

pub(super) fn serve(
    socket: TcpStream,
    base: &str,
    sdp: &str,
    duration: Duration,
    stream: &Stream,
    budget: u16,
) -> Result<(), Box<dyn Error>> {
    socket.set_nodelay(true)?;
    let mut sender = Sender::new(u32::from_be_bytes(random()?), u16::from_be_bytes(random()?));
    let initial = u32::from_be_bytes(random()?);
    let id = u128::from_be_bytes(random()?);
    let rate = stream.mapping().2;
    // The earliest presentation can follow the first packet in decode
    // order. RTP-Info names the instant at NPT zero, even in that case.
    //~ models rfc2326#12.33
    let delay = if let Stream::H264(video) = stream {
        let start = video
            .caveats()
            .iter()
            .find_map(|c| match c {
                Caveat::TransportStart { pts, .. } => Some(*pts),
                _ => None,
            })
            .ok_or("missing H.264 presentation origin")?;
        u32::try_from(start & u64::from(u32::MAX))?
    } else {
        0
    };
    let mut connection = Connection {
        socket,
        decoder: Decoder::new(),
        playback: Playback::new(base, sdp.as_bytes(), duration, id, sender.ssrc())?,
        reports: Control::new(initial, rate)?,
        schedule: Schedule::new(jitter()?),
        clock: Clock::default(),
        origin: Instant::now(),
        idle: Duration::ZERO,
        partial: None,
        rate,
        first: initial.wrapping_add(delay),
        stopped: false,
    };
    let result = stream.send(&mut sender, initial, budget, |due, packet| {
        connection.transmit(due, packet)
    });

    // A clean disconnect or a completed TEARDOWN unwinds the callback
    // without confirming the unsent packet.
    if !connection.stopped {
        result?;
        if connection.ready(duration, &sender, true)? && connection.schedule.reports_left() > 0 {
            connection.report(&sender, true)?;
        }
    }
    Ok(())
}

/// One presentation, control session and RTP source.
struct Connection<'a> {
    /// Both replies and binary frames go to this connection.
    socket: TcpStream,

    /// Partial control requests and client reports.
    decoder: Decoder,

    /// Pure RTSP playback state.
    playback: Playback<'a>,

    /// RTCP clock and compound packet buffer.
    reports: Control,

    /// Media and periodic report deadlines on the running clock.
    schedule: Schedule,

    /// Counts only time spent playing.
    clock: Clock,

    /// Monotonic origin for all connection deadlines.
    origin: Instant,

    /// Last complete request before playback or while paused.
    idle: Duration,

    /// Start of an unfinished request, even during playback.
    partial: Option<Duration>,

    /// Ticks per second in the attached track.
    rate: u32,

    /// RTP timestamp of the first presentation instant.
    first: u32,

    /// The client explicitly ended playback or closed between messages.
    stopped: bool,
}

impl Connection<'_> {
    fn transmit(&mut self, due: Duration, packet: &Prepared<'_>) -> io::Result<()> {
        if !self.ready(due, packet.sender(), false)? {
            return Err(io::Error::new(ErrorKind::ConnectionAborted, "player left"));
        }
        let channel = self.channels()?.media;
        frame(&mut self.socket, channel, packet.bytes())?;
        self.schedule.sent(self.elapsed());
        Ok(())
    }

    fn elapsed(&self) -> Duration {
        self.clock.elapsed(self.origin.elapsed())
    }

    fn channels(&self) -> io::Result<Channels> {
        self.playback
            .channels()
            .ok_or_else(|| io::Error::other("missing RTSP transport"))
    }

    fn report(&mut self, sender: &Sender, last: bool) -> io::Result<()> {
        let channel = self.channels()?.control;
        let unix = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let elapsed = self.elapsed();
        let data = self
            .reports
            .encode(sender, unix, elapsed, last)
            .map_err(io::Error::other)?;
        frame(&mut self.socket, channel, data)
    }

    /// While waiting for a deadline, use the socket as the wakeup source.
    /// When due, service at most one queued chunk before the next packet.
    fn ready(&mut self, due: Duration, sender: &Sender, ending: bool) -> io::Result<bool> {
        let mut checked = false;
        while !self.stopped {
            let playing = self.playback.state() == State::Playing;
            let now = self.origin.elapsed();
            let mut wait = if playing {
                let elapsed = self.clock.elapsed(now);
                if ending && elapsed >= due {
                    return Ok(true);
                }
                match self.schedule.action(elapsed, due) {
                    Action::Wait(delay) => delay,
                    Action::Report => {
                        // The second report after the final RTP packet
                        // also carries BYE. Continue servicing RTSP until
                        // the last picture's presentation interval ends.
                        self.report(sender, ending && self.schedule.reports_left() == 1)?;
                        self.schedule.reported(self.elapsed(), jitter()?);
                        continue;
                    }
                    Action::Media if checked => return Ok(true),
                    Action::Media => Duration::ZERO,
                    Action::Late => {
                        return Err(io::Error::new(
                            ErrorKind::TimedOut,
                            "RTSP delivery fell more than 100 ms behind schedule",
                        ));
                    }
                }
            } else {
                remaining(self.idle, now)?
            };
            if let Some(start) = self.partial {
                wait = wait.min(remaining(start, now)?);
            }
            self.requests(wait, sender.next_sequence())?;
            checked = true;
        }
        Ok(false)
    }

    fn requests(&mut self, wait: Duration, sequence: u16) -> io::Result<()> {
        let mut bytes = [0; 4096];
        let result = if wait.is_zero() {
            self.socket.set_nonblocking(true)?;
            let result = self.socket.read(&mut bytes);
            self.socket.set_nonblocking(false)?;
            result
        } else {
            self.socket.set_read_timeout(Some(wait))?;
            self.socket.read(&mut bytes)
        };
        let mut input = match result {
            Ok(0) if !self.decoder.is_empty() => {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "incomplete RTSP item",
                ));
            }
            Ok(0) => {
                self.stopped = true;
                return Ok(());
            }
            Ok(n) => &bytes[..n],
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let received = self.origin.elapsed();
        while !input.is_empty() {
            let Some(item) = feed(&mut self.decoder, &mut input)? else {
                self.partial = partial_since(&self.decoder, self.partial, received);
                continue;
            };
            self.partial = None;
            match item {
                Item::Message(message) => {
                    let position = self
                        .clock
                        .position(received, sequence, self.first, self.rate);
                    let reply = self
                        .playback
                        .respond(message, position)
                        .map_err(io::Error::other)?;
                    write(&mut self.socket, &mut [IoSlice::new(&reply)])?;
                    self.idle = self.origin.elapsed();
                    let state = self.playback.state();
                    self.clock
                        .replied(state == State::Playing, received, self.idle);
                    if state == State::Closed {
                        self.stopped = true;
                        break;
                    }
                }
                Item::Frame(frame) => {
                    // This fixed session does not act on receiver reports.
                    if self
                        .playback
                        .channels()
                        .is_none_or(|pair| pair.control != frame.channel)
                    {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "unexpected interleaved channel",
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Expose the boundary when a split blank line precedes a partial
/// request. An LF inside an unfinished item simply continues that item.
fn feed<'a>(decoder: &'a mut Decoder, input: &mut &[u8]) -> io::Result<Option<Item<'a>>> {
    if !decoder.is_empty() && input.starts_with(b"\n") {
        let (mut byte, rest) = input.split_at(1);
        *input = rest;
        decoder.feed(&mut byte)
    } else {
        decoder.feed(input)
    }
    .map_err(io::Error::other)
}

/// A standalone CRLF can arrive in two reads. Once it has been
/// consumed, a partial request no longer holds a deadline.
fn partial_since(decoder: &Decoder, previous: Option<Duration>, now: Duration) -> Option<Duration> {
    (!decoder.is_empty()).then_some(previous.unwrap_or(now))
}

fn remaining(start: Duration, now: Duration) -> io::Result<Duration> {
    let left = IDLE.saturating_sub(now.saturating_sub(start));
    if left.is_zero() {
        Err(io::Error::new(
            ErrorKind::TimedOut,
            "RTSP request timed out",
        ))
    } else {
        Ok(left)
    }
}

fn frame(socket: &mut TcpStream, channel: u8, data: &[u8]) -> io::Result<()> {
    let prefix = Frame { channel, data }.prefix().map_err(io::Error::other)?;
    write(socket, &mut [IoSlice::new(&prefix), IoSlice::new(data)])
}

/// Write an entire reply or frame with a single deadline across short writes.
fn write(socket: &mut TcpStream, mut bytes: &mut [IoSlice<'_>]) -> io::Result<()> {
    let start = Instant::now();
    while !bytes.is_empty() {
        let left = WRITE_LIMIT.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Err(io::Error::new(ErrorKind::TimedOut, "RTSP write timed out"));
        }
        socket.set_write_timeout(Some(left))?;
        match socket.write_vectored(bytes) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(sent) => IoSlice::advance_slices(&mut bytes, sent),
            Err(e) if e.kind() == ErrorKind::Interrupted => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_new_item_gets_a_fresh_deadline_after_a_split_line() {
        let start = Duration::from_secs(1);
        let later = Duration::from_secs(59);
        for (prefix, expected) in [(&b"\r"[..], later), (b"OPTIONS * RTSP/1.0\r", start)] {
            let mut decoder = Decoder::new();
            let mut head = prefix;
            assert!(feed(&mut decoder, &mut head).unwrap().is_none());
            let mut partial = partial_since(&decoder, None, start);
            let mut rest = &b"\nGET_"[..];
            while !rest.is_empty() {
                assert!(feed(&mut decoder, &mut rest).unwrap().is_none());
                partial = partial_since(&decoder, partial, later);
            }
            assert_eq!(partial, Some(expected));
        }
    }

    #[test]
    fn a_blank_line_releases_the_partial_request_deadline_at_every_split() {
        for boundary in 0..=2 {
            let mut decoder = Decoder::new();
            let (mut a, mut b) = b"\r\n".split_at(boundary);
            let start = Duration::from_secs(10);
            assert!(decoder.feed(&mut a).unwrap().is_none());
            let partial = partial_since(&decoder, None, start);
            assert_eq!(partial, (boundary == 1).then_some(start));
            assert!(decoder.feed(&mut b).unwrap().is_none());
            assert_eq!(partial_since(&decoder, partial, start + IDLE), None);
        }
    }
}
