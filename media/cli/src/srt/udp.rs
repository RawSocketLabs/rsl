//! Connected UDP driver for a single cleartext live caller.

use std::error::Error;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

use media::{Container, Plan};
use srt::{Call, Connection, Header, Packet, Sender};

use crate::random;

const CONNECT: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_millis(250);
const READ_INTERVAL: Duration = Duration::from_millis(2);
const DRAIN_MARGIN: Duration = Duration::from_millis(60);

/// Limits and successful data writes for the final report.
pub(super) struct Delivery {
    /// Receiver's negotiated delivery delay.
    pub(super) latency: Duration,

    /// Rounded down to complete transport packets.
    pub(super) payload_bytes: u16,

    /// Original datagrams accepted by the local socket.
    pub(super) messages: u64,

    /// Additional writes to repair lost or late packets.
    pub(super) repairs: u64,
}

/// Check the same deadline before sending and after receiving.
fn connecting(elapsed: Duration) -> Result<(), &'static str> {
    if elapsed >= CONNECT {
        Err("SRT listener did not complete the handshake within 3 seconds")
    } else {
        Ok(())
    }
}

/// All datagrams share the local caller port and one monotonic origin.
struct Flow {
    /// Connected to filter feedback by the listener's endpoint.
    socket: UdpSocket,

    /// Read a complete UDP payload before applying the packet limits.
    incoming: Vec<u8>,

    /// Reused for every outgoing packet.
    outgoing: Vec<u8>,

    /// Origin of both handshake and data timestamps.
    start: Instant,

    /// Successful retransmissions only.
    repairs: u64,
}

impl Flow {
    fn open(destination: SocketAddr) -> io::Result<Self> {
        let socket = match destination {
            SocketAddr::V4(_) => UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?,
            SocketAddr::V6(_) => UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))?,
        };
        socket.connect(destination)?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            incoming: vec![0; 65_536],
            outgoing: Vec::with_capacity(1500),
            start: Instant::now(),
            repairs: 0,
        })
    }

    fn write(&mut self, packet: &Packet<'_>) -> io::Result<()> {
        packet.write(&mut self.outgoing).map_err(io::Error::other)?;
        let bytes = self.socket.send(&self.outgoing)?;
        if bytes != self.outgoing.len() {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "incomplete SRT datagram",
            ));
        }
        if matches!(
            packet.header,
            Header::Data {
                retransmitted: true,
                ..
            }
        ) {
            self.repairs += 1;
        }
        Ok(())
    }

    /// Timestamp after the socket read. A short datagram still consumes one
    /// slot in a read batch, so it cannot masquerade as an empty queue.
    fn read(&mut self) -> io::Result<Option<(Duration, &[u8])>> {
        match self.socket.recv(&mut self.incoming) {
            Ok(len) => Ok(Some((self.start.elapsed(), &self.incoming[..len]))),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Use a fixed retry clock and a total deadline, even on an active socket.
    fn connect(&mut self, call: Call<'_>) -> Result<Connection, Box<dyn Error>> {
        let local = self.socket.local_addr()?.ip();
        let socket = loop {
            let n = u32::from_be_bytes(random()?) & 0x3fff_ffff;
            if n != 0 {
                break n;
            }
        };
        let initial = u32::from_be_bytes(random()?) & 0x7fff_ffff;
        let mut caller = call.start(local, socket, initial)?;
        let mut retry = Duration::ZERO;
        loop {
            let now = self.start.elapsed();
            connecting(now)?;
            if now >= retry {
                let Some(request) = caller.request(now) else {
                    return Err("missing SRT handshake request".into());
                };
                self.write(&request)?;
                retry = now + RETRY;
            }
            if let Some((received, bytes)) = self.read()? {
                connecting(received)?;
                let Ok(packet) = Packet::decode(bytes) else {
                    continue;
                };
                if caller.receive(&packet)? {
                    if let Some(connection) = caller.connection() {
                        return Ok(connection);
                    }
                    retry = Duration::ZERO;
                }
            } else {
                self.wait_until(retry.min(CONNECT));
            }
        }
    }

    /// Wake for feedback even during long gaps between input pictures.
    fn wait_until(&self, target: Duration) {
        let wait = target
            .saturating_sub(self.start.elapsed())
            .min(READ_INTERVAL);
        if !wait.is_zero() {
            thread::sleep(wait);
        }
    }

    /// Limit each turn's reads so feedback cannot starve timers or media.
    fn service(&mut self, sender: &mut Sender, goal: Goal) -> io::Result<()> {
        loop {
            let mut empty = false;
            for _ in 0..16 {
                let Some((received, bytes)) = self.read()? else {
                    empty = true;
                    break;
                };
                let Ok(packet) = Packet::decode(bytes) else {
                    continue;
                };
                if let Some(reply) = sender
                    .receive(received, &packet)
                    .map_err(io::Error::other)?
                {
                    self.write(&reply)?;
                }
            }
            let now = self.start.elapsed();
            match goal.action(now, sender) {
                Action::Ready => return Ok(()),
                Action::Late => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "SRT delivery fell behind the media clock",
                    ));
                }
                Action::Wait(until) if empty => self.wait_until(until),
                Action::Wait(_) => (),
                Action::Poll => {
                    if let Some(packet) = sender.poll(now).map_err(io::Error::other)? {
                        self.write(&packet)?;
                    }
                }
            }
        }
    }
}

/// Next application event, in the same clock as transport timers.
#[derive(Clone, Copy)]
enum Goal {
    /// Wait for this group, allowing a limited amount of scheduling jitter.
    Media {
        /// Absolute elapsed time since the handshake began.
        due: Duration,

        /// Maximum delay for receiver credit and retransmissions.
        slack: Duration,
    },

    /// All input has been submitted. Keep servicing feedback through playout.
    Drain,
}

/// One step before the next media or close operation.
#[derive(Debug, PartialEq, Eq)]
enum Action {
    /// Submit the group or close the connection.
    Ready,

    /// A timer or repair takes priority.
    Poll,

    /// Wait for feedback until the given elapsed time.
    Wait(Duration),

    /// The next message can no longer be sent on schedule.
    Late,
}

impl Goal {
    fn action(self, now: Duration, sender: &Sender) -> Action {
        let (ready, mut wake) = match self {
            Self::Media { due, slack } => {
                let cutoff = due.saturating_add(slack);
                if now >= cutoff {
                    return Action::Late;
                }
                (sender.send_at().map(|at| due.max(at)), cutoff)
            }
            Self::Drain => (
                sender.drain_at().map(|at| at.saturating_add(DRAIN_MARGIN)),
                Duration::MAX,
            ),
        };
        let timer = sender.deadline();
        if now >= timer {
            return Action::Poll;
        }
        if let Some(at) = ready {
            if at <= now {
                return Action::Ready;
            }
            wake = wake.min(at);
        }
        Action::Wait(timer.min(wake))
    }
}

/// Check the listener's negotiated limit before committing the first message.
pub(super) fn send(
    plan: &Plan<Container>,
    call: Call<'_>,
    destination: SocketAddr,
    budget: u16,
) -> Result<Delivery, Box<dyn Error>> {
    let mut flow = Flow::open(destination)?;
    let connection = flow.connect(call)?;
    let mut sender = connection.sender();
    let latency = connection.latency();
    let slack = latency.clamp(Duration::from_millis(100), Duration::from_secs(5));
    let mut origin = None;
    let mut messages = 0;
    let payload_bytes = u16::try_from(connection.payload_limit())?.min(budget) / 188 * 188;
    let result = plan.send_mpeg_ts(payload_bytes, |offset, data| {
        let start = *origin.get_or_insert_with(|| flow.start.elapsed());
        let due = start.saturating_add(offset);
        flow.service(&mut sender, Goal::Media { due, slack })?;
        let packet = sender
            .send(flow.start.elapsed(), data)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::other("SRT sender lost flow credit"))?;
        flow.write(&packet)?;
        messages += 1;
        Ok(())
    });
    let result = result.map_err(Box::<dyn Error>::from).and_then(|()| {
        flow.service(&mut sender, Goal::Drain)?;
        Ok(())
    });
    let closed = flow.write(&sender.shutdown(flow.start.elapsed()));
    result?;
    closed?;
    Ok(Delivery {
        latency,
        payload_bytes,
        messages,
        repairs: flow.repairs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_at_the_deadline_is_already_late() {
        assert!(connecting(CONNECT.saturating_sub(Duration::from_nanos(1))).is_ok());
        assert!(connecting(CONNECT).is_err());
        assert!(connecting(CONNECT + RETRY).is_err());
    }

    #[test]
    fn short_datagrams_are_distinct_from_an_empty_socket() {
        let listener = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut flow = Flow::open(listener.local_addr().unwrap()).unwrap();
        let destination = flow.socket.local_addr().unwrap();
        assert_eq!(flow.read().unwrap(), None);
        listener.send_to(&[0; 8], destination).unwrap();
        let limit = Instant::now() + Duration::from_secs(3);
        loop {
            assert!(Instant::now() < limit);
            if let Some((_, bytes)) = flow.read().unwrap() {
                assert_eq!(bytes, [0; 8]);
                break;
            }
            thread::yield_now();
        }
    }
}
