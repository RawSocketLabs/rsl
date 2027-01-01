//! Prepare the same MPEG-TS plan for preview and SRT delivery.

mod udp;

use std::error::Error;
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr};
use std::process::ExitCode;

use clap::Args;
use media::{Container, Kind, Plain};
use srt::Call;

use crate::files::{Files, Place};

/// Send an H.264 track as MPEG-TS to an SRT listener
///
/// Calls one unicast listener in cleartext live mode. Use a trusted
/// link. The complete transport stream needs temporary disk space even
/// with --plan. No authentication, encryption, audio or file transfers.
#[derive(Args)]
pub(crate) struct Srt {
    /// MP4 or MOV with avc1 video, or - for a pipe
    #[arg(value_parser = Place::parser())]
    file: Place,

    /// Numeric listener address and UDP port, such as 127.0.0.1:9000
    destination: SocketAddr,

    /// Use the only video track
    #[arg(long, conflicts_with = "track", required_unless_present = "track")]
    video: bool,

    /// Select the video track by its number from inspect
    #[arg(long, value_name = "NUMBER")]
    track: Option<u32>,

    /// Minimum receiver delay in milliseconds. The listener may require more
    #[arg(long, default_value_t = 120, value_name = "MS", value_parser = clap::value_parser!(u16).range(1..))]
    latency_ms: u16,

    /// Public stream name, 1 to 512 UTF-8 bytes. Sent in cleartext
    #[arg(long, value_name = "NAME")]
    stream_id: Option<String>,

    /// Maximum MPEG-TS bytes per message, rounded down to whole 188-byte packets
    #[arg(long, default_value_t = 1316, value_name = "BYTES", value_parser = clap::value_parser!(u16).range(188..=1316))]
    payload_bytes: u16,

    /// Prepare and describe the stream without opening a socket
    #[arg(long)]
    plan: bool,
}

impl Srt {
    pub(crate) fn run(&self, out: &mut impl Write) -> Result<ExitCode, Box<dyn Error>> {
        if self.file.is_stderr() {
            return Ok(ExitCode::FAILURE);
        }
        let mut destination = self.destination;
        destination.set_ip(destination.ip().to_canonical());
        let ip = destination.ip();
        if ip.is_multicast()
            || ip.is_unspecified()
            || ip == Ipv4Addr::BROADCAST
            || destination.port() == 0
        {
            return Err(Files::wrong(
                "SRT needs a unicast listener and a nonzero UDP port",
            ));
        }
        let mut call = Call::default().latency_ms(self.latency_ms);
        if let Some(name) = &self.stream_id {
            call = call.stream_id(name);
        }
        call.validate()?;

        let source = self.file.open_tracks(None)?;
        let selected = if self.video {
            source.only(Kind::Video)
        } else {
            source.keep(self.track)
        };
        let plan = selected.plan_as(Container::MpegTs)?;
        let &[track] = plan.tracks() else {
            return Err("SRT needs one H.264 track".into());
        };
        let name = source
            .path()
            .map_or_else(|| "piped input".into(), |path| path.to_string_lossy());
        let budget = self.payload_bytes / 188 * 188;
        let delivery = (!self.plan)
            .then(|| udp::send(&plan, call, destination, budget))
            .transpose()?;
        let (delay, bytes, timing) = match &delivery {
            Some(d) => (d.latency.as_millis(), d.payload_bytes, "negotiated"),
            None => (u128::from(self.latency_ms), budget, "minimum"),
        };

        writeln!(out, "SRT  {destination}  caller  live  cleartext")?;
        if let Some(name) = &self.stream_id {
            writeln!(out, "stream ID  {}", Plain(name))?;
        }
        writeln!(
            out,
            "{timing} latency {delay} ms, up to {bytes} MPEG-TS bytes per message"
        )?;
        writeln!(
            out,
            "copies H.264 track {track} of {} into {} bytes of MPEG-TS",
            Plain(&name),
            plan.result().size()
        )?;
        if let Some(d) = delivery {
            writeln!(
                out,
                "sent {} messages, {} retransmissions",
                d.messages, d.repairs
            )?;
        }
        for caveat in plan.caveats() {
            writeln!(out, "{caveat}")?;
        }
        Ok(ExitCode::SUCCESS)
    }
}
