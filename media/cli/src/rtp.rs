//! One MPEG transport program over one-way RTP/AVP.

mod schedule;
mod udp;

use std::error::Error;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::process::ExitCode;

use clap::Args;
use crypto::RandomSource;
use media::rtp::Mp2t;
use media::{Container, Kind, Plain};
use os_random::OsRandom;

use crate::files::{Files, Place};

/// Send one H.264 video track as MPEG-TS over RTP and UDP
///
/// For loopback or a provisioned one-way unicast link. RTP is sent in
/// the clear, with sender reports on the next port and no feedback or
/// congestion control. The receiver must already be listening. Preparing
/// the complete stream needs temporary disk space even with --plan.
#[derive(Args)]
pub(crate) struct Rtp {
    /// An MP4 or MOV file with avc1 video, or - to read from a pipe
    #[arg(value_parser = Place::parser())]
    file: Place,

    /// A numeric unicast destination with an even RTP port, such as 127.0.0.1:5004
    destination: SocketAddr,

    /// Use the only video track
    #[arg(long, conflicts_with = "track", required_unless_present = "track")]
    video: bool,

    /// Select a video track by its number from inspect
    #[arg(long, value_name = "NUMBER")]
    track: Option<u32>,

    /// Maximum RTP bytes per datagram, including the RTP header but excluding UDP and IP
    #[arg(long, default_value_t = 1328, value_name = "BYTES")]
    datagram_bytes: u16,

    /// Show the stream and both destinations without opening a socket
    #[arg(long)]
    plan: bool,

    /// With --plan, write only a receiver's SDP description to standard output
    #[arg(long, requires = "plan")]
    sdp: bool,
}

/// A unicast destination with separate RTP and RTCP ports.
#[derive(Clone, Copy)]
struct Pair {
    /// Even UDP port for media.
    media: SocketAddr,

    /// Following odd UDP port for control.
    control: SocketAddr,
}

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    OsRandom.fill_bytes(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes)
}

impl Pair {
    fn new(destination: SocketAddr) -> Result<Self, Box<dyn Error>> {
        let mut media = destination;
        media.set_ip(destination.ip().to_canonical());
        let ip = media.ip();
        if ip.is_multicast() || ip.is_unspecified() || ip == std::net::Ipv4Addr::BROADCAST {
            return Err(Files::wrong("RTP needs a unicast destination"));
        }
        if media.port() == 0 || !media.port().is_multiple_of(2) {
            return Err(Files::wrong("use an even RTP port from 2 through 65534"));
        }
        let mut control = media;
        control.set_port(media.port() + 1);
        Ok(Self { media, control })
    }

    /// Standalone receiver configuration. The connection address is the
    /// data sink. The origin uses a private placeholder and a fresh session
    /// identifier, so creating the description needs no interface lookup.
    //~ models rfc8866#5.2
    fn sdp(self, id: u64) -> String {
        let (family, origin) = if self.media.is_ipv4() {
            ("IP4", "10.0.0.1")
        } else {
            ("IP6", "fd00::1")
        };
        let ip = self.media.ip();
        let port = self.media.port();
        let payload = Mp2t::PAYLOAD_TYPE;
        let rate = Mp2t::CLOCK_RATE;
        let bandwidth = schedule::SENDER_BPS;
        format!(
            "v=0\r\n\
             o=- {id} 0 IN {family} {origin}\r\n\
             s=rmedia MP2T\r\n\
             c=IN {family} {ip}\r\n\
             t=0 0\r\n\
             m=video {port} RTP/AVP {payload}\r\n\
             b=RS:{bandwidth}\r\n\
             b=RR:0\r\n\
             a=rtpmap:{payload} MP2T/{rate}\r\n\
             a=recvonly\r\n"
        )
    }
}

impl Rtp {
    pub(crate) fn run(&self, out: &mut impl Write) -> Result<ExitCode, Box<dyn Error>> {
        if self.file.is_stderr() {
            return Ok(ExitCode::FAILURE);
        }
        if self.sdp && matches!(self.destination, SocketAddr::V6(addr) if addr.scope_id() != 0) {
            return Err(Files::wrong("SDP cannot carry an IPv6 zone identifier"));
        }
        let pair = Pair::new(self.destination)?;
        let packets = Mp2t::capacity(usize::from(self.datagram_bytes));
        if packets == 0 || self.datagram_bytes > 65_507 {
            return Err(Files::wrong("use --datagram-bytes from 200 through 65507"));
        }

        let source = self.file.open_tracks(None)?;
        let selected = if self.video {
            source.only(Kind::Video)
        } else {
            source.keep(self.track)
        };
        let plan = selected.plan_as(Container::MpegTs)?;
        let [track] = plan.tracks() else {
            return Err("RTP needs one H.264 track".into());
        };
        if self.sdp {
            // Keep the decimal identifier in the signed 64-bit range for players.
            let id = u64::from_be_bytes(random()?) >> 1;
            out.write_all(pair.sdp(id).as_bytes())?;
            return Ok(ExitCode::SUCCESS);
        }
        if !self.plan {
            udp::send(&plan, pair, self.datagram_bytes)?;
        }

        writeln!(
            out,
            "RTP  {}  MP2T/{}  payload type {}",
            pair.media,
            Mp2t::CLOCK_RATE,
            Mp2t::PAYLOAD_TYPE
        )?;
        writeln!(
            out,
            "RTCP  {}  sender {} bit/s  receiver 0 bit/s",
            pair.control,
            schedule::SENDER_BPS
        )?;
        let unit = if packets == 1 { "packet" } else { "packets" };
        writeln!(
            out,
            "up to {packets} transport {unit} per datagram ({}-byte limit)",
            self.datagram_bytes
        )?;
        let name = source
            .path()
            .map_or_else(|| "piped input".into(), |path| path.to_string_lossy());
        writeln!(
            out,
            "copies H.264 track {track} of {} into {} bytes of MPEG-TS",
            Plain(&name),
            plan.result().size()
        )?;
        for caveat in plan.caveats() {
            writeln!(out, "{caveat}")?;
        }
        Ok(ExitCode::SUCCESS)
    }
}
