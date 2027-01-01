//! Serve a prepared recording on a single RTSP/1.0 connection.

mod clock;
mod connection;

use std::error::Error;
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::process::ExitCode;
use std::time::Duration;

use clap::Args;
use media::rtp::H264;
use rtsp::TRACK;

use super::{Audio, Stream, Tracks, random};
use crate::files::{Files, Place};

/// Serve one H.264, AAC-LC or Opus track to one RTSP player over TCP
///
/// Prints the URL when ready. Ask the player for interleaved TCP. The
/// first connection gets the stream, without authentication or encryption.
/// The default listens only on this machine. Preparing the track uses
/// temporary disk space even with --plan.
#[derive(Args)]
pub(crate) struct Rtsp {
    /// MP4 or MOV with avc1 video or AAC-LC, Ogg Opus with --opus, or - for a pipe
    #[arg(value_parser = Place::parser())]
    file: Place,

    /// Numeric local unicast address and port. Use port 0 to let the OS choose
    #[arg(default_value = "127.0.0.1:8554")]
    listen: SocketAddr,

    #[command(flatten)]
    tracks: Tracks,

    #[command(flatten)]
    audio: Audio,

    /// Maximum RTP bytes per packet, including RTP headers and excluding RTSP framing
    #[arg(long, default_value_t = 1328, value_name = "BYTES")]
    packet_bytes: u16,

    /// Check the stream and show the listening address without opening a socket
    #[arg(long)]
    plan: bool,

    /// With --plan, print only the SDP the server would offer in DESCRIBE
    #[arg(long, requires = "plan")]
    sdp: bool,
}

impl Rtsp {
    pub(crate) fn run(&self, out: &mut impl Write) -> Result<ExitCode, Box<dyn Error>> {
        if self.file.is_stderr() {
            return Ok(ExitCode::FAILURE);
        }
        let listen = self.listen;
        let ip = listen.ip().to_canonical();
        if ip.is_unspecified()
            || ip.is_multicast()
            || ip == Ipv4Addr::BROADCAST
            || matches!(listen, SocketAddr::V6(addr) if addr.scope_id() != 0 || addr.ip().to_ipv4_mapped().is_some())
        {
            return Err(Files::wrong(
                "use a local unicast IPv4 or unscoped IPv6 address",
            ));
        }
        let audio = self.audio.minimum()?;
        let minimum = audio.unwrap_or(H264::MIN_DATAGRAM_BYTES);
        if self.packet_bytes < minimum {
            return Err(Files::wrong(&format!(
                "use --packet-bytes of at least {minimum}"
            )));
        }

        let source = self.file.open_tracks(None)?;
        let selected = self.tracks.select(&source, audio.is_some());
        let stream = if audio.is_some() {
            self.audio
                .prepare(&selected, self.packet_bytes, "--packet-bytes", self.plan)?
        } else {
            Stream::H264(selected.prepare_h264()?)
        };
        let (name, payload, rate) = stream.mapping();
        let duration = duration(&stream, rate)?;
        if self.plan && !self.sdp {
            if listen.port() == 0 {
                writeln!(out, "RTSP  {ip}  automatic port")?;
            } else {
                writeln!(out, "RTSP  rtsp://{listen}/media/")?;
            }
            writeln!(out, "one TCP client  {name}/{rate}  payload type {payload}")?;
            let file = source
                .path()
                .map_or_else(|| "piped input".into(), |path| path.to_string_lossy());
            stream.describe(out, &file, self.packet_bytes, self.audio.include_trimmed)?;
            return Ok(ExitCode::SUCCESS);
        }
        let id = u64::from_be_bytes(random()?) >> 1;
        let sdp = description(&stream, listen, id, duration);
        if self.sdp {
            out.write_all(sdp.as_bytes())?;
            return Ok(ExitCode::SUCCESS);
        }

        let listener = TcpListener::bind(listen)?;
        let base = format!("rtsp://{}/media/", listener.local_addr()?);
        writeln!(out, "{base}")?;
        out.flush()?;
        let (socket, _) = listener.accept()?;
        drop(listener);
        connection::serve(socket, &base, &sdp, duration, &stream, self.packet_bytes)
            .map_err(|error| format!("RTSP playback failed: {}", crate::with_causes(&*error)))?;
        Ok(ExitCode::SUCCESS)
    }
}

/// Normal play time includes all the samples that are actually sent.
fn duration(stream: &Stream, rate: u32) -> Result<Duration, Box<dyn Error>> {
    let ticks = match stream {
        Stream::H264(video) => video.duration_ticks(),
        Stream::Opus(audio) => audio.encoded_samples(),
        Stream::Aac(audio) => audio.encoded_samples(),
        Stream::Transport { .. } => return Err("RTSP needs a direct media track".into()),
    };
    let rate = u64::from(rate);
    let nanos = (ticks % rate * 1_000_000_000 + rate / 2) / rate;
    Ok(Duration::from_secs(ticks / rate) + Duration::from_nanos(nanos))
}

/// The player chooses the destination in SETUP. Port zero and the null
/// connection address carry no UDP destination.
//~ models rfc2326#C.1.1
//~ models rfc2326#C.1.5
//~ models rfc2326#C.1.7
fn description(stream: &Stream, listen: SocketAddr, id: u64, duration: Duration) -> String {
    let (family, null) = if listen.is_ipv4() {
        ("IP4", "0.0.0.0")
    } else {
        ("IP6", "::")
    };
    let ip = listen.ip();
    let name = stream.mapping().0;
    let end = format!("{}.{:09}", duration.as_secs(), duration.subsec_nanos());
    let end = end.trim_end_matches('0').trim_end_matches('.');
    let media = stream.media_description(0);
    format!(
        "v=0\r\n\
         o=- {id} 0 IN {family} {ip}\r\n\
         s=rmedia {name}\r\n\
         c=IN {family} {null}\r\n\
         t=0 0\r\n\
         a=control:*\r\n\
         a=range:npt=0-{end}\r\n\
         {media}a=control:{TRACK}\r\n"
    )
}
