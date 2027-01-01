//! Paced UDP driver. The media plan owns the source and packetization.

use std::error::Error;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use base64::{Engine, engine::general_purpose::STANDARD};
use media::rtp::{Prepared, Sender, SenderReport};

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

/// One reporting source and the media clock its reports describe.
struct Control<'a> {
    /// A fresh Base64 name for this session, independent of its SSRC.
    cname: &'a str,

    /// The RTP timestamp at the session's monotonic origin.
    initial: u32,

    /// Sampling clock advertised for this stream.
    rate: u32,

    /// Space for a complete compound datagram, reused between reports.
    bytes: Vec<u8>,
}

impl Control<'_> {
    fn encode(
        &mut self,
        sender: &Sender,
        unix: Duration,
        elapsed: Duration,
        last: bool,
    ) -> Result<&[u8], media::rtp::Error> {
        let timestamp = SenderReport::rtp_at(self.initial, self.rate, elapsed);
        let report = sender.report(SenderReport::ntp_from_unix(unix), timestamp, self.cname)?;
        let compound = if last { report.goodbye() } else { report };
        compound.write(&mut self.bytes)?;
        Ok(&self.bytes)
    }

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

fn jitter() -> io::Result<u32> {
    random().map(u32::from_be_bytes)
}

pub(super) fn send(stream: &Stream, pair: Pair, budget: u16) -> Result<(), Box<dyn Error>> {
    let mut sender = Sender::new(u32::from_be_bytes(random()?), u16::from_be_bytes(random()?));
    let initial = u32::from_be_bytes(random()?);
    let mut schedule = Schedule::new(jitter()?);

    // RFC 7022 §§4.2 and 5. Never put a username or hostname on the wire.
    let mut name = [0; 16];
    STANDARD
        .encode_slice(random::<12>()?, &mut name)
        .map_err(|_| "could not encode the RTCP canonical name")?;
    let media = Flow::open(pair.media)?;
    let reports = Flow::open(pair.control)?;
    let (_, payload, rate) = stream.mapping();
    let mut control = Control {
        rate,
        cname: str::from_utf8(&name)?,
        initial,
        bytes: Vec::new(),
    };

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
    match stream {
        Stream::Transport { plan, .. } => plan.send_mp2t(&mut sender, initial, budget, transmit)?,
        Stream::H264(video) => video.send_h264(&mut sender, payload, initial, budget, transmit)?,
        Stream::Aac(audio) => audio.send_aac(&mut sender, payload, initial, budget, transmit)?,
        Stream::Opus(audio) => audio.send_opus(&mut sender, payload, initial, budget, transmit)?,
    }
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

#[cfg(test)]
mod tests {
    use media::rtp::Mp2t;

    use super::*;

    #[test]
    fn opus_reports_advance_on_the_audio_clock() {
        let sender = Sender::new(7, 8);
        let mut control = Control {
            cname: "abcdefghijklmnop",
            initial: u32::MAX - 2000,
            rate: media::OpusStream::CLOCK_RATE,
            bytes: Vec::new(),
        };
        let elapsed = Duration::from_millis(110);
        let stamp = control.initial.wrapping_add(5280);
        let packet = control.encode(&sender, elapsed, elapsed, true).unwrap();
        assert_eq!(&packet[16..20], &stamp.to_be_bytes());
    }

    #[test]
    fn a_periodic_report_excludes_the_packet_waiting_at_its_deadline() {
        let mut sender = Sender::new(7, 123);
        let mut data = Vec::new();
        let first = Mp2t::new(42, &[0x47; 188]).unwrap();
        first.prepare(&mut sender, &mut data).unwrap().sent();
        let second = Mp2t::new(225_042, &[0x47; 376]).unwrap();
        let pending = second.prepare(&mut sender, &mut data).unwrap();
        let mut control = Control {
            cname: "abcdefghijklmnop",
            initial: 42,
            rate: Mp2t::CLOCK_RATE,
            bytes: Vec::new(),
        };
        let mut schedule = Schedule::new(1 << 31);
        schedule.sent(Duration::ZERO);
        let due = Duration::from_millis(2500);
        assert_eq!(schedule.action(due, due), Action::Report);
        let report = control.encode(pending.sender(), due, due, false).unwrap();
        assert_eq!(report.len(), 56);
        assert_eq!(&report[16..20], &225_042_u32.to_be_bytes());
        assert_eq!(&report[20..28], &[0, 0, 0, 1, 0, 0, 0, 188]);
        assert_eq!(&report[38..54], b"abcdefghijklmnop");
        schedule.reported(due, 0);
        assert_eq!(schedule.action(due, due), Action::Media);
        pending.sent();

        let end = Duration::from_secs(3);
        let last = control.encode(&sender, end, end, true).unwrap();
        assert_eq!(&last[16..20], &270_042_u32.to_be_bytes());
        assert_eq!(&last[20..28], &[0, 0, 0, 2, 0, 0, 2, 52]);
        assert_eq!(&last[38..54], b"abcdefghijklmnop");
        assert_eq!(&last[56..], &[0x81, 203, 0, 1, 0, 0, 0, 7]);
    }
}
