//! Paced UDP driver. The media plan owns the source and packetization.

use std::error::Error;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use media::rtp::{Prepared, Sender};

use super::report::{Control, jitter};

use super::schedule::{Action, Schedule};
use super::{Pair, Stream, random};

/// One outbound flow. Keep errors on the two UDP sockets separate.
struct Flow {
    /// Local ephemeral port in the destination address family.
    socket: UdpSocket,

    /// Fixed unicast destination for the whole session.
    destination: SocketAddr,
}

impl Flow {
    fn open(destination: SocketAddr) -> io::Result<Self> {
        let socket = match destination {
            SocketAddr::V4(_) => UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?,
            SocketAddr::V6(_) => UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))?,
        };
        // Once the scheduler permits a write, never queue behind a full
        // local send buffer. Backpressure ends this attempt unconfirmed.
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            destination,
        })
    }

    fn send(&self, bytes: &[u8]) -> io::Result<()> {
        let sent = self.socket.send_to(bytes, self.destination)?;
        if sent != bytes.len() {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "incomplete UDP datagram",
            ));
        }
        Ok(())
    }
}

impl Control {
    fn send(&mut self, flow: &Flow, sender: &Sender, start: Instant, last: bool) -> io::Result<()> {
        let now = SystemTime::now();
        let elapsed = start.elapsed();
        let unix = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(io::Error::other)?;
        flow.send(
            self.encode(sender, unix, elapsed, last)
                .map_err(io::Error::other)?,
        )
    }
}

pub(super) fn send(stream: &Stream, pair: Pair, budget: u16) -> Result<(), Box<dyn Error>> {
    let mut sender = Sender::new(u32::from_be_bytes(random()?), u16::from_be_bytes(random()?));
    let initial = u32::from_be_bytes(random()?);
    let mut schedule = Schedule::new(jitter()?);

    let media = Flow::open(pair.media)?;
    let reports = Flow::open(pair.control)?;
    let mut control = Control::new(initial, stream.mapping().2)?;

    // Opening and looking ahead in the spool do not consume playback time.
    let mut origin = None;
    let transmit = |due: Duration, pending: &Prepared<'_>| {
        let start = *origin.get_or_insert_with(Instant::now);
        loop {
            match schedule.action(start.elapsed(), due) {
                Action::Wait(delay) => thread::sleep(delay),
                Action::Report => {
                    control.send(&reports, pending.sender(), start, false)?;
                    schedule.reported(start.elapsed(), jitter()?);
                }
                Action::Media => {
                    media.send(pending.bytes())?;
                    schedule.sent(start.elapsed());
                    return Ok(());
                }
                Action::Late => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "RTP delivery fell more than 100 ms behind schedule",
                    ));
                }
            }
        }
    };
    stream.send(&mut sender, initial, budget, transmit)?;
    if let Some(start) = origin {
        // Media and control use separate sockets. A receiver such as
        // FFmpeg can handle BYE first and discard the last queued NAL.
        // Allow it to drain before taking the final clock sample.
        thread::sleep(Duration::from_millis(50));
        control
            .send(&reports, &sender, start, true)
            .map_err(|error| format!("media sent, final RTCP report failed: {error}"))?;
    }
    Ok(())
}
