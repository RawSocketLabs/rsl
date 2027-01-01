//! One audio or video track over one-way RTP/AVP.

mod schedule;
mod udp;

use std::error::Error;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::process::ExitCode;

use clap::Args;
use crypto::RandomSource;
use media::rtp::{AacHbr, H264, Mp2t};
use media::{AacStream, AvcStream, Container, Kind, OpusStream, Plain, Plan};
use os_random::OsRandom;

use crate::files::{Files, Place};

/// Send H.264 video, AAC-LC or Opus over RTP and UDP
///
/// For loopback or a provisioned one-way unicast link. RTP is sent in
/// the clear, with sender reports on the next port and no feedback or
/// congestion control. The receiver must already be listening. Preparing
/// the complete stream needs temporary disk space even with --plan.
#[derive(Args)]
pub(crate) struct Rtp {
    /// MP4 or MOV with avc1 video or AAC-LC, Ogg Opus with --opus, or - for a pipe
    #[arg(value_parser = Place::parser())]
    file: Place,

    /// A numeric unicast destination with an even RTP port, such as 127.0.0.1:5004
    destination: SocketAddr,

    #[command(flatten)]
    tracks: Tracks,

    #[command(flatten)]
    payload: Payload,

    /// Allow --opus or --aac to send audio hidden by the file's start and end trims
    #[arg(long, requires = "rtp_audio", conflicts_with_all = ["video", "h264"])]
    include_trimmed: bool,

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

/// Choose the RTP encoding and the audio samples eligible to be sent.
#[derive(Args)]
struct Payload {
    /// Send H.264 directly in packetization mode 1 with payload type 96
    #[arg(long)]
    h264: bool,

    /// Send one Ogg Opus audio track directly with payload type 111
    #[arg(long, group = "rtp_audio", conflicts_with_all = ["video", "h264"])]
    opus: bool,

    /// Send one MP4 or MOV AAC-LC audio track directly with payload type 97
    #[arg(long, group = "rtp_audio", conflicts_with_all = ["video", "h264"])]
    aac: bool,
}

/// Exactly one source track, chosen by kind or index.
#[derive(Args)]
struct Tracks {
    /// Use the only video track, in MPEG-TS unless --h264 is given
    #[arg(long, conflicts_with = "track", required_unless_present_any = ["track", "opus", "aac", "include_trimmed"])]
    video: bool,

    /// Select the track by its number from inspect
    #[arg(long, value_name = "NUMBER")]
    track: Option<u32>,
}

/// The same prepared stream supplies the description, preview and sender.
enum Stream {
    /// A single-program MPEG transport.
    Transport {
        /// Complete prepared program and timing.
        plan: Box<Plan<Container>>,

        /// Selected source track.
        track: u32,
    },

    /// Direct video with parameter sets repeated in-band.
    H264(AvcStream),

    /// One complete AAC-LC access unit per MPEG4-GENERIC packet.
    Aac(AacStream),

    /// One complete audio packet per datagram on the encoded clock.
    Opus(OpusStream),
}

impl Stream {
    /// Encoding name, payload type and sampling rate advertised in SDP.
    const fn mapping(&self) -> (&'static str, u8, u32) {
        match self {
            Self::Transport { .. } => ("MP2T", Mp2t::PAYLOAD_TYPE, Mp2t::CLOCK_RATE),
            Self::H264(_) => ("H264", 96, H264::CLOCK_RATE),
            Self::Aac(audio) => ("MPEG4-GENERIC", 97, audio.sample_rate()),
            Self::Opus(_) => ("opus", 111, OpusStream::CLOCK_RATE),
        }
    }

    fn trims(&self) -> Option<String> {
        let (file, before, after) = match self {
            Self::Opus(audio) => ("Ogg", u64::from(audio.pre_skip()), audio.end_trim()),
            Self::Aac(audio) => ("MP4", audio.start_trim(), audio.end_trim()),
            _ => return None,
        };
        (before != 0 || after != 0).then(|| {
            format!("{file} hides {before} leading and {after} trailing samples per channel")
        })
    }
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
    fn sdp(self, id: u64, stream: &Stream) -> String {
        let (family, origin) = if self.media.is_ipv4() {
            ("IP4", "10.0.0.1")
        } else {
            ("IP6", "fd00::1")
        };
        let ip = self.media.ip();
        let port = self.media.port();
        let (encoding, payload, rate) = stream.mapping();
        let (medium, channels, parameters) = match stream {
            Stream::Transport { .. } => ("video", "", String::new()),
            Stream::H264(video) => {
                let [profile, constraints, level] = video.profile_level_id();
                let parameters = format!(
                    "a=fmtp:{payload} packetization-mode=1;profile-level-id={profile:02x}{constraints:02x}{level:02x}\r\n"
                );
                ("video", "", parameters)
            }

            // MPEG-4 Systems audio profile indication 0x29 (AAC Profile
            // Level 2) for mono/stereo AAC-LC at 44.1 or 48 kHz. The SDP
            // profile-level-id field uses decimal, unlike config.
            //~ models rfc3640#4.1
            //~ models rfc3640#3.3.6
            Stream::Aac(audio) => {
                let mut config = String::new();
                for byte in audio.audio_specific_config() {
                    write!(config, "{byte:02X}").expect("writing to a string");
                }
                let parameters = format!(
                    "a=fmtp:{payload} streamtype=5;profile-level-id=41;mode=AAC-hbr;config={config};\
                     sizeLength=13;indexLength=3;indexDeltaLength=3;constantDuration={}\r\n",
                    AacStream::FRAME_SAMPLES,
                );
                let channels = if audio.channels() == 1 { "/1" } else { "/2" };
                ("audio", channels, parameters)
            }

            // Even a mono stream uses a two-channel rtpmap. Describe
            // the actual signal separately for this fixed session.
            //~ models rfc7587#7
            Stream::Opus(audio) => {
                let stereo = u8::from(audio.has_stereo());
                let parameters =
                    format!("a=fmtp:{payload} sprop-stereo={stereo};stereo={stereo}\r\n");
                ("audio", "/2", parameters)
            }
        };
        let bandwidth = schedule::SENDER_BPS;
        format!(
            "v=0\r\n\
             o=- {id} 0 IN {family} {origin}\r\n\
             s=rmedia {encoding}\r\n\
             c=IN {family} {ip}\r\n\
             t=0 0\r\n\
             m={medium} {port} RTP/AVP {payload}\r\n\
             b=RS:{bandwidth}\r\n\
             b=RR:0\r\n\
             a=rtpmap:{payload} {encoding}/{rate}{channels}\r\n\
             {parameters}a=recvonly\r\n"
        )
    }
}

impl Rtp {
    /// Check the largest packet even for a preview. A preview never needs
    /// permission to transmit, and the sender must check it before binding.
    fn audio(&self, stream: Stream) -> Result<Stream, Box<dyn Error>> {
        let (codec, needed) = match &stream {
            Stream::Aac(audio) => ("AAC", audio.minimum_datagram_bytes()),
            Stream::Opus(audio) => ("Opus", audio.minimum_datagram_bytes()),
            _ => return Ok(stream),
        };
        if self.datagram_bytes < needed {
            return Err(Files::wrong(&format!(
                "an {codec} packet must fit in one datagram. Use --datagram-bytes {needed} or larger"
            )));
        }
        if self.include_trimmed {
            return Ok(match stream {
                Stream::Aac(audio) => Stream::Aac(audio.include_trimmed()),
                Stream::Opus(audio) => Stream::Opus(audio.include_trimmed()),
                _ => stream,
            });
        }
        if !self.plan
            && let Some(warning) = stream.trims()
        {
            return Err(Files::wrong(&format!(
                "{warning}. Use --include-trimmed only if the receiver may hear them"
            )));
        }
        Ok(stream)
    }

    pub(crate) fn run(&self, out: &mut impl Write) -> Result<ExitCode, Box<dyn Error>> {
        if self.file.is_stderr() {
            return Ok(ExitCode::FAILURE);
        }
        if self.sdp && matches!(self.destination, SocketAddr::V6(addr) if addr.scope_id() != 0) {
            return Err(Files::wrong("SDP cannot carry an IPv6 zone identifier"));
        }
        let pair = Pair::new(self.destination)?;
        let minimum = if self.payload.opus {
            // Fixed header, TOC byte and at least one byte of frame data.
            14
        } else if self.payload.aac {
            u16::try_from(AacHbr::datagram_len(1)?)?
        } else if self.payload.h264 {
            H264::MIN_DATAGRAM_BYTES
        } else {
            200
        };
        if !(minimum..=65_507).contains(&self.datagram_bytes) {
            return Err(Files::wrong(&format!(
                "use --datagram-bytes from {minimum} through 65507"
            )));
        }

        let source = self.file.open_tracks(None)?;
        let selected = if self.tracks.video {
            source.only(Kind::Video)
        } else if (self.payload.opus || self.payload.aac) && self.tracks.track.is_none() {
            source.only(Kind::Audio)
        } else {
            source.keep(self.tracks.track)
        };
        let stream = if self.payload.opus {
            self.audio(Stream::Opus(selected.prepare_opus()?))?
        } else if self.payload.aac {
            self.audio(Stream::Aac(selected.prepare_aac()?))?
        } else if self.payload.h264 {
            Stream::H264(selected.prepare_h264()?)
        } else {
            let plan = selected.plan_as(Container::MpegTs)?;
            let &[track] = plan.tracks() else {
                return Err("RTP needs one H.264 track".into());
            };
            Stream::Transport {
                plan: Box::new(plan),
                track,
            }
        };
        if self.sdp {
            // Keep the decimal identifier in the signed 64-bit range for players.
            let id = u64::from_be_bytes(random()?) >> 1;
            out.write_all(pair.sdp(id, &stream).as_bytes())?;
            return Ok(ExitCode::SUCCESS);
        }
        if !self.plan {
            udp::send(&stream, pair, self.datagram_bytes)?;
        }

        let name = source
            .path()
            .map_or_else(|| "piped input".into(), |path| path.to_string_lossy());
        self.describe(out, pair, &stream, &name)?;
        Ok(ExitCode::SUCCESS)
    }

    /// Print the same summary before or after delivery.
    fn describe(
        &self,
        out: &mut impl Write,
        pair: Pair,
        stream: &Stream,
        name: &str,
    ) -> io::Result<()> {
        let (encoding, payload, rate) = stream.mapping();
        writeln!(
            out,
            "RTP  {}  {encoding}/{rate}  payload type {payload}",
            pair.media
        )?;
        writeln!(
            out,
            "RTCP  {}  sender {} bit/s  receiver 0 bit/s",
            pair.control,
            schedule::SENDER_BPS
        )?;
        let limit = self.datagram_bytes;
        let caveats = match stream {
            Stream::Transport { plan, track } => {
                let packets = Mp2t::capacity(usize::from(limit));
                let unit = if packets == 1 { "packet" } else { "packets" };
                writeln!(
                    out,
                    "up to {packets} transport {unit} per datagram ({limit}-byte limit)"
                )?;
                writeln!(
                    out,
                    "copies H.264 track {track} of {} into {} bytes of MPEG-TS",
                    Plain(name),
                    plan.result().size()
                )?;
                plan.caveats()
            }
            Stream::H264(video) => {
                writeln!(
                    out,
                    "single NAL units and FU-A fragments ({limit}-byte limit)"
                )?;
                writeln!(
                    out,
                    "copies H.264 track {} of {} directly, {} pictures in {}/90000 s",
                    video.track(),
                    Plain(name),
                    video.pictures(),
                    video.duration_ticks()
                )?;
                video.caveats()
            }
            Stream::Aac(audio) => {
                writeln!(
                    out,
                    "one AAC-LC frame per datagram ({} bytes needed, {limit}-byte limit)",
                    audio.minimum_datagram_bytes()
                )?;
                writeln!(
                    out,
                    "copies AAC-LC track {} of {} directly, {} packets in {}/{rate} s",
                    audio.track(),
                    Plain(name),
                    audio.packets(),
                    audio.encoded_samples()
                )?;
                &[]
            }
            Stream::Opus(audio) => {
                writeln!(
                    out,
                    "one Opus packet per datagram ({} bytes needed, {limit}-byte limit)",
                    audio.minimum_datagram_bytes()
                )?;
                writeln!(
                    out,
                    "copies Opus track {} of {} directly, {} packets in {}/48000 s",
                    audio.track(),
                    Plain(name),
                    audio.packets(),
                    audio.encoded_samples()
                )?;
                &[]
            }
        };
        if let Some(warning) = stream.trims() {
            writeln!(out, "{warning}")?;
            if self.include_trimmed {
                writeln!(out, "sends those samples too (--include-trimmed)")?;
            } else {
                writeln!(out, "sending requires --include-trimmed")?;
            }
        }
        for caveat in caveats {
            writeln!(out, "{caveat}")?;
        }
        Ok(())
    }
}
