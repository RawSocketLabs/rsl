//! Cleartext `HSv5` caller. The driver owns endpoints, timing and retries.

use alloc::vec::Vec;
use core::net::IpAddr;
use core::time::Duration;

use crate::handshake::{
    CONCLUSION, Extension, HSREQ, HSRSP, Handshake, INDUCTION, MAGIC, Parameters,
};
use crate::{Error, Header, Packet, control};

const TSBPD_SEND: u32 = 1;
const TSBPD_RECEIVE: u32 = 2;
const KEY_SELECTOR: u32 = 4;
const LATE_DROP: u32 = 8;
const PERIODIC_NAK: u32 = 16;
const RETRANSMIT_BIT: u32 = 32;
const BYTE_STREAM: u32 = 64;
const LEGACY: u32 = KEY_SELECTOR | RETRANSMIT_BIT;

/// Settings for one live, message-mode connection to a listener.
/// By default request at least 120 ms of playback delay and no stream ID.
#[derive(Clone, Copy, Debug)]
pub struct Call<'a> {
    /// Minimum time the peer should allow for delivery.
    latency_ms: u16,

    /// Public routing name sent in cleartext with the conclusion.
    stream_id: Option<&'a str>,
}

impl Default for Call<'_> {
    fn default() -> Self {
        Self {
            latency_ms: 120,
            stream_id: None,
        }
    }
}

impl<'a> Call<'a> {
    /// Set a positive lower bound for the listener's delivery delay.
    #[must_use]
    pub const fn latency_ms(mut self, milliseconds: u16) -> Self {
        self.latency_ms = milliseconds;
        self
    }

    /// Route by a nonempty public name of up to 512 bytes. Never put a
    /// password or other private data in this field.
    #[must_use]
    pub const fn stream_id(mut self, name: &'a str) -> Self {
        self.stream_id = Some(name);
        self
    }

    /// Validate the options before choosing an address or opening a socket.
    ///
    /// # Errors
    /// Rejects zero latency or an invalid stream identifier.
    pub fn validate(&self) -> Result<(), Error> {
        if self.latency_ms == 0 {
            return Err(Error::Negotiation("expected positive latency"));
        }
        if let Some(name) = self.stream_id {
            Extension::validate_stream_id(name)?;
        }
        Ok(())
    }

    /// Begin a call. Supply the local address, a fresh nonzero random socket
    /// ID and a random 31-bit first sequence number.
    ///
    /// # Errors
    /// Rejects invalid options, IDs or a request that cannot be encoded.
    //~ models ietf-sharabayko-srt#4.3.1.1
    pub fn start(self, local: IpAddr, socket: u32, initial: u32) -> Result<Caller, Error> {
        self.validate()?;
        if socket == 0 {
            return Err(Error::Negotiation("expected a nonzero socket ID"));
        }
        if initial > 0x7fff_ffff {
            return Err(Error::Width("initial sequence", 31));
        }
        let hello = Handshake::induction(socket, initial, local);
        let mut payload = hello.to_bytes().map_err(|_| Error::Handshake)?;
        let params = Parameters {
            version: 0x01_05_00,
            flags: TSBPD_SEND | LEGACY | LATE_DROP,
            receive_ms: 0,
            send_ms: self.latency_ms,
        };
        Extension {
            kind: HSREQ,
            data: &params.to_bytes().map_err(|_| Error::Extension)?,
        }
        .append(&mut payload)?;
        if let Some(name) = self.stream_id {
            Extension::append_stream_id(name, &mut payload)?;
        }
        Ok(Caller {
            hello,
            payload,
            latency_ms: self.latency_ms,
            overhead: if local.is_ipv4() { 44 } else { 64 },
            phase: Phase::Induction {
                extensions: if self.stream_id.is_some() { 5 } else { 1 },
            },
        })
    }
}

/// One live sender's agreement with an SRT listener. Obtain it from
/// [`Caller::connection`] after the listener confirms the call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection {
    /// Destination for feedback from the listener.
    pub(crate) local: u32,

    /// Destination for data and control packets to the listener.
    pub(crate) peer: u32,

    /// First sequence number to transmit.
    pub(crate) initial: u32,

    /// Negotiated delay at the receiver.
    pub(crate) latency: Duration,

    /// Upper bound on packets in flight.
    pub(crate) window: u32,

    /// Space remaining after base IP, UDP and SRT headers.
    pub(crate) payload_limit: usize,
}

impl Connection {
    /// The socket ID that feedback must address.
    #[must_use]
    pub const fn local(&self) -> u32 {
        self.local
    }

    /// Address data and control packets to this socket ID.
    #[must_use]
    pub const fn peer(&self) -> u32 {
        self.peer
    }

    /// First packet number in the 31-bit sequence space.
    #[must_use]
    pub const fn initial(&self) -> u32 {
        self.initial
    }

    /// Larger of the requested delay and the listener's receive delay.
    #[must_use]
    pub const fn latency(&self) -> Duration {
        self.latency
    }

    /// Maximum packets in flight, limited by both endpoints.
    #[must_use]
    pub const fn window(&self) -> u32 {
        self.window
    }

    /// Maximum payload assuming base IP, UDP and SRT headers.
    #[must_use]
    pub const fn payload_limit(&self) -> usize {
        self.payload_limit
    }
}

/// A single attempt with stable IDs and reproducible retries.
#[derive(Debug)]
pub struct Caller {
    /// Our version-four opening offer.
    hello: Handshake,

    /// Fixed fields followed by the extensions used only at conclusion.
    payload: Vec<u8>,

    /// Local lower bound for delivery delay.
    latency_ms: u16,

    /// Number of bytes consumed by transport headers.
    overhead: u32,

    /// The only response that can advance this call.
    phase: Phase,
}

/// Progress through the two exchanges.
#[derive(Debug)]
enum Phase {
    /// Waiting for the listener's cookie.
    Induction {
        /// Extension mask advertised in the conclusion, including any stream ID.
        extensions: u16,
    },

    /// Waiting for the listener's socket and delivery parameters.
    Conclusion {
        /// Destination announced by the listener, or zero for an echoed ID.
        destination: u32,
    },

    /// Both replies accepted.
    Connected(Connection),
}

impl Caller {
    /// Borrow the next request, or repeat the current one after loss. Pass
    /// monotonic time since the start of this call. Returns `None` on success.
    #[must_use]
    pub fn request(&self, elapsed: Duration) -> Option<Packet<'_>> {
        let (destination, payload) = match self.phase {
            Phase::Induction { .. } => (0, &self.payload[..48]),
            Phase::Conclusion { destination } => (destination, self.payload.as_slice()),
            Phase::Connected(_) => return None,
        };
        Some(Packet::control(
            control::HANDSHAKE,
            0,
            timestamp(elapsed),
            destination,
            payload,
        ))
    }

    /// Return the connection parameters after both replies have arrived.
    #[must_use]
    pub const fn connection(&self) -> Option<Connection> {
        match self.phase {
            Phase::Connected(connection) => Some(connection),
            _ => None,
        }
    }

    /// Accept a packet from the selected listener. Returns true on each
    /// transition. Ignore truncated, unrelated, out-of-order and duplicate replies.
    /// Keep the driver's retry deadline running on ignored packets.
    ///
    /// # Errors
    /// On a rejection or incompatible session, the current
    /// request is unchanged. Report the error and abandon this call.
    //~ models ietf-sharabayko-srt#4.3.1
    pub fn receive(&mut self, reply: &Packet<'_>) -> Result<bool, Error> {
        if reply.destination != self.hello.socket
            || self.connection().is_some()
            || !matches!(
                reply.header,
                Header::Control {
                    kind: control::HANDSHAKE,
                    subtype: 0,
                    info: 0
                }
            )
        {
            return Ok(false);
        }
        let Ok((field, tail)) = Handshake::read(reply.payload) else {
            return Ok(false);
        };
        if (1000..=0x7fff_ffff).contains(&field.kind) {
            return Err(Error::Rejected(field.kind));
        }
        match (&self.phase, field.kind) {
            (Phase::Induction { extensions }, INDUCTION) => {
                if field.version != 5 || field.extension != MAGIC || !tail.is_empty() {
                    return Err(Error::Negotiation("expected HSv5 induction"));
                }
                if field.encryption != 0 {
                    return Err(Error::Negotiation("expected a cleartext listener"));
                }

                // Some listeners echo the caller's ID until they allocate a socket.
                let destination = if field.socket == self.hello.socket {
                    0
                } else {
                    field.socket
                };
                let conclusion = Handshake {
                    version: 5,
                    extension: *extensions,
                    kind: CONCLUSION,
                    cookie: field.cookie,
                    ..self.hello
                };
                let fixed = conclusion.to_bytes().map_err(|_| Error::Handshake)?;
                self.payload[..48].copy_from_slice(&fixed);
                self.phase = Phase::Conclusion { destination };
            }
            (Phase::Conclusion { .. }, CONCLUSION) => {
                let connection = match self.establish(field, tail) {
                    Err(Error::Extension) => return Ok(false),
                    result => result?,
                };
                self.phase = Phase::Connected(connection);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Accept just a single HSRSP. No keys, byte stream, filter or group.
    //~ models ietf-sharabayko-srt#4.3.1.2
    //~ models ietf-sharabayko-srt#7.1
    fn establish(&self, field: Handshake, tail: &[u8]) -> Result<Connection, Error> {
        if field.version != 5 || field.encryption != 0 || field.extension != 1 {
            return Err(Error::Negotiation("expected a cleartext HSv5 conclusion"));
        }
        if field.socket == 0 || field.initial != self.hello.initial {
            return Err(Error::Negotiation(
                "invalid listener ID or initial sequence",
            ));
        }
        if field.window == 0 || field.mtu <= self.overhead {
            return Err(Error::Negotiation("empty flow window or insufficient MTU"));
        }
        let mut extensions = Extension::read(tail);
        let response = extensions.next().ok_or(Error::Extension)??;
        if response.kind != HSRSP || extensions.next().transpose()?.is_some() {
            return Err(Error::Negotiation("expected only a handshake response"));
        }
        let params = Parameters::decode_exact(response.data).map_err(|_| Error::Extension)?;
        let required = TSBPD_RECEIVE | LATE_DROP | PERIODIC_NAK | LEGACY;
        if params.flags & (required | BYTE_STREAM) != required {
            return Err(Error::Negotiation(
                "expected timed messages, late drop, periodic NAKs and retransmission flags",
            ));
        }
        let latency_ms = self.latency_ms.max(params.receive_ms);
        Ok(Connection {
            local: self.hello.socket,
            peer: field.socket,
            initial: self.hello.initial,
            window: self.hello.window.min(field.window),
            latency: Duration::from_millis(u64::from(latency_ms)),
            payload_limit: usize::try_from(self.hello.mtu.min(field.mtu) - self.overhead)
                .map_err(|_| Error::Capacity)?,
        })
    }
}

/// The low 32 bits of the connection clock in microseconds.
pub(crate) fn timestamp(elapsed: Duration) -> u32 {
    u32::try_from(elapsed.as_micros() & u128::from(u32::MAX)).expect("masked to 32 bits")
}
