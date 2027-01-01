//! Blocking UDP driver. The media plan owns the source and packetization.

use std::error::Error;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::thread;
use std::time::{Instant, SystemTime};

use base64::{Engine, engine::general_purpose::STANDARD};
use crypto::RandomSource;
use media::rtp::{Mp2t, Sender, SenderReport};
use media::{Container, Plan};
use os_random::OsRandom;

use super::Pair;
use super::schedule::{Action, MAX_LATE, Schedule};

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
        socket.set_write_timeout(Some(MAX_LATE))?;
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

/// One reporting source and the media clock its reports describe.
struct Control<'a> {
    /// Odd destination port of this session.
    flow: Flow,

    /// A fresh Base64 name for this session, independent of its SSRC.
    cname: &'a str,

    /// The RTP timestamp at the session's monotonic origin.
    initial: u32,

    /// Space for a complete compound datagram, reused between reports.
    bytes: Vec<u8>,
}

impl Control<'_> {
    fn report(&mut self, sender: &Sender, start: Instant, last: bool) -> io::Result<()> {
        let now = SystemTime::now();
        let timestamp = SenderReport::rtp_at(self.initial, Mp2t::CLOCK_RATE, start.elapsed());
        let unix = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let report = sender
            .report(SenderReport::ntp_from_unix(unix), timestamp, self.cname)
            .map_err(io::Error::other)?;
        let compound = if last { report.goodbye() } else { report };
        compound.write(&mut self.bytes).map_err(io::Error::other)?;
        self.flow.send(&self.bytes)
    }
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    OsRandom.fill_bytes(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes)
}

fn jitter() -> io::Result<u32> {
    random().map(u32::from_be_bytes)
}

pub(super) fn send(plan: &Plan<Container>, pair: Pair, budget: u16) -> Result<(), Box<dyn Error>> {
    let mut sender = Sender::new(u32::from_be_bytes(random()?), u16::from_be_bytes(random()?));
    let initial = u32::from_be_bytes(random()?);
    let mut schedule = Schedule::new(jitter()?);

    // RFC 7022 §§4.2 and 5. Never put a username or hostname on the wire.
    let mut name = [0; 16];
    STANDARD
        .encode_slice(random::<12>()?, &mut name)
        .map_err(|_| "could not encode the RTCP canonical name")?;
    let media = Flow::open(pair.media)?;
    let mut control = Control {
        flow: Flow::open(pair.control)?,
        cname: str::from_utf8(&name)?,
        initial,
        bytes: Vec::new(),
    };

    // Opening and looking ahead in the spool do not consume playback time.
    let mut origin = None;
    plan.send_mp2t(&mut sender, initial, budget, |due, pending| {
        let start = *origin.get_or_insert_with(Instant::now);
        loop {
            match schedule.action(start.elapsed(), due) {
                Action::Wait(delay) => thread::sleep(delay),
                Action::Report => {
                    control.report(pending.sender(), start, false)?;
                    schedule.reported(start.elapsed(), jitter()?);
                }
                Action::Media => return media.send(pending.bytes()),
                Action::Late => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "RTP delivery fell more than 100 ms behind the program clock",
                    ));
                }
            }
        }
    })?;
    if let Some(start) = origin {
        control
            .report(&sender, start, true)
            .map_err(|error| format!("media sent, final RTCP report failed: {error}"))?;
    }
    Ok(())
}
