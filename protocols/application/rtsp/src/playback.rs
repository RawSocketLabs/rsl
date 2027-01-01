//! One RTSP/1.0 presentation over a single interleaved connection.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use crate::{Channels, Error, Line, MAX_BODY, Message, Version};

mod requests;

/// Media-level relative control URL to put in the session description.
pub const TRACK: &str = "trackID=0";

const PRESENTATION: &str = "OPTIONS, DESCRIBE, PLAY, PAUSE, TEARDOWN, GET_PARAMETER, SET_PARAMETER";
const PUBLIC: &str =
    "OPTIONS, DESCRIBE, SETUP, PLAY, PAUSE, TEARDOWN, GET_PARAMETER, SET_PARAMETER";

/// State after the latest response. Finish writing that response before
/// acting on a transition.
//~ models rfc2326#A.2
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// No transport has been selected.
    Idle,

    /// A transport is ready, playback has not started.
    Ready,

    /// Send scheduled packets while continuing to process requests.
    Playing,

    /// Keep the current media position and pending packet.
    Paused,

    /// A teardown or explicit connection close ended this connection.
    Closed,
}

/// Correlation between the next RTP packet and the presentation clock.
/// The timestamp is for the given normal play time. It can differ from
/// the packet's own timestamp when video is reordered.
//~ models rfc2326#12.33
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    /// Normal play time since the start of the presentation, excluding pauses.
    pub elapsed: Duration,

    /// Sequence number of the next RTP packet to send.
    pub sequence: u16,

    /// RTP time of `elapsed` on the presentation clock.
    pub timestamp: u32,
}

/// Server-side control for one on-demand track. No socket, timer, source
/// file or random generator is accessed. Use one instance per connection.
#[derive(Debug)]
pub struct Playback<'a> {
    /// Absolute presentation URL ending with a slash.
    base: &'a str,

    /// Session description supplied by the application.
    description: &'a [u8],

    /// End of the presentation on its normal play clock.
    duration: Duration,

    /// Opaque identifier sent with the SETUP reply.
    id: String,

    /// Synchronization source used by the RTP sender.
    ssrc: u32,

    /// Current control state.
    state: State,

    /// Negotiated RTP and RTCP channels, if any.
    channels: Option<Channels>,
}

/// A decision that can be applied only after the reply has been encoded.
enum Decision {
    /// Advertise supported operations.
    Options,

    /// Return the caller's SDP.
    Describe,

    /// Establish or replace the transport in Ready.
    Setup(Channels),

    /// Start or resume the media clock.
    Play,

    /// Freeze the media clock.
    Pause,

    /// Release the presentation.
    Teardown,

    /// Acknowledge an empty parameter request.
    KeepAlive,

    /// Report required features this server cannot provide.
    Unsupported(String),

    /// Reject without changing playback.
    Refuse(u16, &'static str),
}

impl Playback<'_> {
    /// The state the driver should observe before sending the next packet.
    #[must_use]
    pub const fn state(&self) -> State {
        self.state
    }

    /// Interleaved channels, from successful SETUP until closure.
    #[must_use]
    pub const fn channels(&self) -> Option<Channels> {
        self.channels
    }

    /// Process a single request, recording a transition only if a reply
    /// can be built. Use the first packet's position until PLAY, and keep
    /// it frozen during PAUSE. An unsupported request produces an RTSP error
    /// response. Stop the connection on any read or write failure.
    ///
    /// # Errors
    /// A response instead of a request, an already closed connection,
    /// or an unrepresentable reply.
    pub fn respond(&mut self, message: Message<'_>, position: Position) -> Result<Vec<u8>, Error> {
        if self.state == State::Closed {
            return Err(Error::Closed);
        }
        let Line::Request { method, target } = message.line else {
            return Err(Error::StartLine);
        };
        let headers = message.headers;
        let sequence = headers
            .single("CSeq")
            .ok()
            .flatten()
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        let timestamp = headers.single("Timestamp");
        let decision = if sequence.is_none() || timestamp.is_err() {
            Decision::Refuse(400, "Bad Request")
        } else if message.version != Version::V1 {
            Decision::Refuse(505, "RTSP Version Not Supported")
        } else {
            self.decide(method, target, headers, !message.body.is_empty())
                .unwrap_or(Decision::Refuse(400, "Bad Request"))
        };
        let close = headers.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("Connection")
                && v.split(',')
                    .any(|item| item.trim().eq_ignore_ascii_case("close"))
        });
        let mut fields = Vec::new();
        if let Some(sequence) = sequence {
            fields.push(("CSeq", sequence));
        }

        //~ models rfc2326#12.38
        if let Ok(Some(stamp)) = timestamp {
            fields.push(("Timestamp", stamp));
        }

        //~ models rfc2326#12.34
        if matches!(decision, Decision::Play) && headers.single("Scale")?.is_some() {
            fields.push(("Scale", "1"));
        }

        //~ models rfc2326#12.4
        if matches!(decision, Decision::Refuse(405 | 455, _)) {
            let track = target.strip_prefix(self.base) == Some(TRACK);
            fields.push(("Allow", if track { PUBLIC } else { PRESENTATION }));
        }
        self.reply(&decision, fields, position, close)
    }

    fn reply(
        &mut self,
        decision: &Decision,
        echoed: Vec<(&str, &str)>,
        position: Position,
        close: bool,
    ) -> Result<Vec<u8>, Error> {
        let mut fields = echoed;
        let mut state = self.state;
        let mut channels = self.channels;
        let mut body: &[u8] = &[];
        let mut status = 200;
        let mut reason = "OK";
        let transport;
        let range;
        let info;
        match *decision {
            Decision::Options => fields.push(("Public", PUBLIC)),
            Decision::Describe => {
                fields.push(("Content-Base", self.base));
                fields.push(("Content-Type", "application/sdp"));
                body = self.description;
            }
            Decision::Setup(pair) => {
                transport = format!(
                    "RTP/AVP/TCP;unicast;interleaved={}-{};ssrc={:08X};mode=\"PLAY\"",
                    pair.media, pair.control, self.ssrc
                );
                fields.push(("Transport", &transport));
                channels = Some(pair);
                state = State::Ready;
            }
            Decision::Play => {
                range = format!("npt={}-{}", npt(position.elapsed), npt(self.duration));
                info = format!(
                    "url={}{TRACK};seq={};rtptime={}",
                    self.base, position.sequence, position.timestamp
                );
                fields.push(("Range", &range));
                fields.push(("RTP-Info", &info));
                state = State::Playing;
            }
            Decision::Pause => state = State::Paused,
            Decision::Teardown => state = State::Closed,
            Decision::KeepAlive => (),
            Decision::Unsupported(ref names) => {
                status = 551;
                reason = "Option Not Supported";
                fields.push(("Unsupported", names));
            }
            Decision::Refuse(code, why) => {
                status = code;
                reason = why;
            }
        }
        if channels.is_some()
            && state != State::Closed
            && status == 200
            && !matches!(decision, Decision::Describe | Decision::Options)
        {
            fields.push(("Session", &self.id));
        }
        if close || state == State::Closed {
            fields.push(("Connection", "close"));
            state = State::Closed;
            channels = None;
        }
        let bytes = Line::Response { status, reason }.encode(Version::V1, &fields, body)?;
        self.state = state;
        self.channels = channels;
        Ok(bytes)
    }
}

/// Write a decimal normal play time with no floating-point rounding.
fn npt(time: Duration) -> String {
    let mut value = format!("{}.{:09}", time.as_secs(), time.subsec_nanos());
    while value.ends_with('0') {
        value.pop();
    }
    if value.ends_with('.') {
        value.pop();
    }
    value
}

impl<'a> Playback<'a> {
    /// Serve a precomputed SDP at an absolute `rtsp://` URL ending
    /// in `/`. Set the media control attribute to [`TRACK`]. Choose
    /// a fresh random session identifier and use the RTP sender's SSRC.
    ///
    /// # Errors
    /// Reject a missing, oversized or ambiguous base URL, empty description,
    /// oversized body or zero duration.
    //~ models rfc2326#3.4
    pub fn new(
        base: &'a str,
        description: &'a [u8],
        duration: Duration,
        session: u128,
        ssrc: u32,
    ) -> Result<Self, Error> {
        let Some(address) = base.strip_prefix("rtsp://") else {
            return Err(Error::StartLine);
        };
        if base.len() > 2048
            || !address.ends_with('/')
            || address.starts_with('/')
            || !address
                .bytes()
                .all(|c| c.is_ascii_graphic() && !b"?#,;@\\<>\"".contains(&c))
        {
            return Err(Error::StartLine);
        }
        if description.len() > MAX_BODY {
            return Err(Error::BodyTooLong);
        }
        if duration.is_zero() || description.is_empty() {
            return Err(Error::Length);
        }
        Ok(Self {
            base,
            description,
            duration,
            id: format!("{session:032x}"),
            ssrc,
            state: State::Idle,
            channels: None,
        })
    }
}
