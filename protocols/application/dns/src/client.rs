//! A synchronous DNS stub resolver (the `client` feature).
//!
//! [`Resolver::query`] sends a UDP query to the configured server. It checks the source
//! address, transaction ID, response bit and question before accepting a reply. A matching reply
//! with the truncation bit set triggers a TCP query to the same server.
//! [`Resolver::query_udp`] and [`Resolver::query_tcp`] select a single transport.
//! For an existing [`Message`], use [`Resolver::exchange_udp`] or [`Resolver::exchange_tcp`]
//! to keep the caller's transaction ID, flags and sections.
//!
//! ```no_run
//! use dns::{QType, Resolver};
//!
//! let resolver = Resolver::new("1.1.1.1:53".parse().unwrap());
//! for ip in resolver.resolve_ipv4("example.com").unwrap() {
//!     println!("{ip}");
//! }
//! ```

use crate::{Message, QType, Question, RData};
use bnb::bitstream::{BitError, ErrorKind};
use bnb::{DatagramSocket, MessageDatagram};
use deps::rand::RngExt;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::time::Duration;

/// An error from a [`Resolver`] query.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ResolveError {
    /// The socket failed (bind, send, or receive).
    #[error("resolver I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// The response could not be decoded, or another codec error occurred.
    #[error("resolver codec error: {0}")]
    Codec(#[from] BitError),

    /// The encoded query exceeds the TCP frame's 16-bit byte-length limit.
    /// The source error carries the actual byte count and field width.
    #[error("DNS query exceeds the TCP frame length limit: {0}")]
    QueryTooLong(#[source] BitError),

    /// The query name is not a valid domain name.
    #[error("invalid query name: {0}")]
    Name(#[from] crate::DnsError),

    /// UDP attempts were exhausted without a matching response. Carries the number of attempts.
    #[error("no response after {0} attempt(s) (timed out)")]
    Timeout(u32),

    /// The response set the TC (truncated) bit — the answer didn't fit a UDP datagram.
    /// [`query`](Resolver::query) retries such a response over TCP automatically; this
    /// surfaces only from [`query_udp`](Resolver::query_udp).
    #[error("response truncated (TC bit); retry over TCP")]
    Truncated,

    /// The TCP reply had an unexpected ID, an unset response bit, or a different question.
    #[error("TCP response did not match the query (id, QR, or question mismatch)")]
    Mismatch,
}

/// A synchronous stub resolver that sends queries to one DNS server.
/// [`query`](Self::query) tries UDP first and retries a truncated response over TCP.
#[derive(Debug, Clone)]
pub struct Resolver {
    /// Destination address and port for both transports.
    server: SocketAddr,

    /// Socket timeout for UDP reads and for TCP reads and writes after connecting.
    timeout: Duration,

    /// Additional UDP attempts after a receive timeout or a mismatched reply.
    retries: u8,
}

impl Resolver {
    /// A resolver targeting `server` (e.g. `"1.1.1.1:53"`), with a 5-second per-attempt
    /// timeout and 2 retries.
    #[must_use]
    pub fn new(server: SocketAddr) -> Self {
        Self {
            server,
            timeout: Duration::from_secs(5),
            retries: 2,
        }
    }

    /// Set the UDP receive timeout and the read and write timeouts on a connected TCP socket.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Set the number of additional UDP attempts after a timeout or mismatched reply.
    #[must_use]
    pub fn with_retries(mut self, retries: u8) -> Self {
        self.retries = retries;
        self
    }

    /// Query the server for `name`/`qtype`, over UDP, **falling back to TCP** if the UDP
    /// response is truncated (the TC bit) — a stub resolver's standard behavior (RFC 1035
    /// §4.2). For a single transport use [`query_udp`](Self::query_udp) / [`query_tcp`](Self::query_tcp).
    ///
    /// # Errors
    /// [`ResolveError`] on an invalid name, socket failure, timeout, or (from the TCP leg) a
    /// mismatched response.
    pub fn query(&self, name: &str, qtype: QType) -> Result<Message, ResolveError> {
        match self.query_udp(name, qtype) {
            Err(ResolveError::Truncated) => self.query_tcp(name, qtype),
            other => other,
        }
    }

    /// Query over **UDP only**. A truncated response is [`ResolveError::Truncated`] (it does
    /// not fall back to TCP — use [`query`](Self::query) for that).
    ///
    /// # Errors
    /// [`ResolveError`] on an invalid name, socket failure, timeout across all attempts, or a
    /// truncated response.
    pub fn query_udp(&self, name: &str, qtype: QType) -> Result<Message, ResolveError> {
        self.exchange_udp(&Self::build_query(name, qtype)?)
    }

    /// Send a caller-built query over UDP using the configured timeout and retries.
    /// Replies must match the server, transaction ID, response bit and questions.
    /// The caller chooses the ID and should use a fresh, unpredictable one per query.
    ///
    /// ```
    /// use dns::{Message, ResolveError, Resolver};
    ///
    /// fn send(resolver: &Resolver, request: &Message) -> Result<Message, ResolveError> {
    ///     match resolver.exchange_udp(request) {
    ///         Err(ResolveError::Truncated) => resolver.exchange_tcp(request),
    ///         result => result,
    ///     }
    /// }
    /// ```
    ///
    /// # Errors
    /// Reports socket or codec errors, exhausted attempts, or [`ResolveError::Truncated`].
    /// To retry a truncated reply over TCP, pass the same query to [`Self::exchange_tcp`].
    pub fn exchange_udp(&self, query: &Message) -> Result<Message, ResolveError> {
        // Bind an ephemeral local port in the server's address family.
        let bind: SocketAddr = if self.server.is_ipv6() {
            (Ipv6Addr::UNSPECIFIED, 0).into()
        } else {
            (Ipv4Addr::UNSPECIFIED, 0).into()
        };
        let sock = UdpSocket::bind(bind)?;
        sock.set_read_timeout(Some(self.timeout))?;

        let mut datagram = MessageDatagram::new(sock);
        self.exchange(&mut datagram, query)
    }

    /// Query over **TCP** (RFC 1035 §4.2.2: the message is framed by a 2-byte big-endian
    /// length prefix). Used automatically by [`query`](Self::query) as the truncation
    /// fallback, and directly when a single query and response should use TCP.
    ///
    /// # Errors
    /// [`ResolveError`] on an invalid name, connection/timeout failure, a decode error, or a
    /// response that doesn't match the query. An oversized query (over 65535 bytes)
    /// returns [`ResolveError::QueryTooLong`].
    pub fn query_tcp(&self, name: &str, qtype: QType) -> Result<Message, ResolveError> {
        self.exchange_tcp(&Self::build_query(name, qtype)?)
    }

    /// Send a caller-built query over a new TCP connection and read one reply.
    /// The reply must match the transaction ID, have the response bit set, and
    /// match the questions if it includes a question section.
    ///
    /// # Errors
    /// Reports [`ResolveError::QueryTooLong`] before connecting if the encoded query
    /// exceeds 65,535 bytes, or a socket, codec or response matching error.
    pub fn exchange_tcp(&self, query: &Message) -> Result<Message, ResolveError> {
        let query_bytes = query.to_bytes()?;
        let len = u16::try_from(query_bytes.len()).map_err(|_| {
            ResolveError::QueryTooLong(BitError::count_out_of_range(query_bytes.len(), 16, 0))
        })?;

        let mut stream = TcpStream::connect(self.server)?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;

        // Send: 2-byte length prefix, then the message.
        stream.write_all(&len.to_be_bytes())?;
        stream.write_all(&query_bytes)?;
        stream.flush()?;

        // Receive: 2-byte length prefix, then exactly that many message bytes.
        let mut len_buf = [0u8; 2];
        stream.read_exact(&mut len_buf)?;
        let resp_len = usize::from(u16::from_be_bytes(len_buf));
        let mut resp_buf = vec![0u8; resp_len];
        stream.read_exact(&mut resp_buf)?;

        let resp = Message::decode_exact(&resp_buf)?;
        // RFC 7766 §7 requires question matching when the TCP reply includes one.
        if resp.header.id != query.header.id
            || !resp.header.is_response()
            || (!resp.questions.is_empty() && !questions_match(query, &resp))
        {
            return Err(ResolveError::Mismatch);
        }
        Ok(resp)
    }

    /// Build a recursive query message (random id, RD set) for `name`/`qtype`.
    fn build_query(name: &str, qtype: QType) -> Result<Message, ResolveError> {
        let question = Question::builder().name_str(name)?.qtype(qtype).build()?;
        Ok(Message::query(deps::rand::rng().random::<u16>(), question))
    }

    /// The transport-agnostic query exchange: send, then read one response, validating it
    /// against the query; retry on timeout. Generic over the datagram socket so tests can
    /// drive it with a `MockDatagramSocket`.
    fn exchange<D: DatagramSocket<Addr = SocketAddr>>(
        &self,
        datagram: &mut MessageDatagram<D>,
        query: &Message,
    ) -> Result<Message, ResolveError> {
        let attempts = u32::from(self.retries) + 1;
        let mut reply = None;

        for _ in 0..attempts {
            datagram.send_message(query, &self.server)?;
            let (resp, from) = match datagram.recv_message::<Message>() {
                Ok(reply) => reply,
                Err(e) if is_timeout(&e) => continue,
                Err(e) => return Err(ResolveError::Codec(e)),
            };

            let matches_query = from == self.server
                && resp.header.id == query.header.id
                && resp.header.is_response()
                && questions_match(query, &resp);

            if matches_query {
                reply = Some(resp);
                break;
            }
        }

        let resp = reply.ok_or(ResolveError::Timeout(attempts))?;
        if resp.header.state.truncated() {
            Err(ResolveError::Truncated)
        } else {
            Ok(resp)
        }
    }

    /// Resolve `name` to its IPv4 (A-record) addresses.
    ///
    /// # Errors
    /// As [`query`](Self::query).
    pub fn resolve_ipv4(&self, name: &str) -> Result<Vec<Ipv4Addr>, ResolveError> {
        let resp = self.query(name, QType::A)?;
        Ok(resp
            .answers
            .iter()
            .filter_map(|r| match &r.data {
                RData::A(ip) => Some(*ip),
                _ => None,
            })
            .collect())
    }

    /// Resolve `name` to its IPv6 (AAAA-record) addresses.
    ///
    /// # Errors
    /// As [`query`](Self::query).
    pub fn resolve_ipv6(&self, name: &str) -> Result<Vec<Ipv6Addr>, ResolveError> {
        let resp = self.query(name, QType::AAAA)?;
        Ok(resp
            .answers
            .iter()
            .filter_map(|r| match &r.data {
                RData::Aaaa(ip) => Some(*ip),
                _ => None,
            })
            .collect())
    }
}

/// Match questions without changing the case preserved by the wire codec
/// ([RFC 4343 §2](https://www.rfc-editor.org/rfc/rfc4343.html#section-2)).
fn questions_match(query: &Message, response: &Message) -> bool {
    query.questions.len() == response.questions.len()
        && query
            .questions
            .iter()
            .zip(&response.questions)
            .all(|(sent, received)| {
                let sent_labels = sent.name.labels();
                let received_labels = received.name.labels();
                u16::from(sent.qtype) == u16::from(received.qtype)
                    && u16::from(sent.qclass) == u16::from(received.qclass)
                    && sent_labels.len() == received_labels.len()
                    && sent_labels
                        .iter()
                        .zip(received_labels)
                        .all(|(a, b)| a.eq_ignore_ascii_case(b))
            })
}

/// Whether a receive error is a timeout (a UDP read timeout surfaces as `WouldBlock` on Unix,
/// `TimedOut` on Windows).
fn is_timeout(e: &BitError) -> bool {
    matches!(
        e.kind,
        ErrorKind::Io(k)
            if matches!(k, std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
    )
}

/// The query-validation / retry logic driven by a scripted `MockDatagramSocket` — no real
/// server, no network.
#[cfg(test)]
mod component {
    use super::*;
    use crate::QClass;
    use crate::{Header, Record, State};
    use bnb::MockDatagramSocket;

    fn server() -> SocketAddr {
        "127.0.0.1:53".parse().unwrap()
    }

    fn query(id: u16) -> Message {
        Message::query(
            id,
            Question::builder()
                .name_str("example.com")
                .unwrap()
                .qtype(QType::A)
                .qclass(QClass::Internet)
                .build()
                .unwrap(),
        )
    }

    /// A response `Message` echoing `id`, with one A answer, optionally truncated.
    fn response(id: u16, ip: Ipv4Addr, truncated: bool) -> Message {
        let answer = Record::builder_for("example.com", RData::A(ip))
            .ttl(60)
            .build()
            .unwrap();
        let header = Header::builder()
            .id(id)
            .state(State::new().with_response(true).with_truncated(truncated))
            .build()
            .unwrap();
        Message::builder()
            .header(header)
            .questions(vec![
                Question::builder()
                    .name_str("example.com")
                    .unwrap()
                    .qtype(QType::A)
                    .qclass(QClass::Internet)
                    .build()
                    .unwrap(),
            ])
            .answers(vec![answer])
            .build()
            .unwrap()
    }

    fn drive(
        resolver: &Resolver,
        query: &Message,
        sock: MockDatagramSocket,
    ) -> Result<Message, ResolveError> {
        let mut md = MessageDatagram::new(sock);
        resolver.exchange(&mut md, query)
    }

    #[test]
    fn a_matching_response_is_returned() {
        let sock = MockDatagramSocket::new();
        sock.push_inbound(
            &response(0x1234, Ipv4Addr::new(1, 2, 3, 4), false)
                .to_bytes()
                .unwrap(),
            server(),
        );
        let got = drive(&Resolver::new(server()), &query(0x1234), sock).unwrap();
        assert_eq!(got.answers[0].data, RData::A(Ipv4Addr::new(1, 2, 3, 4)));
    }

    #[test]
    fn questions_match_by_wire_code_and_case_insensitive_labels() {
        let mut sent = query(1);
        sent.questions[0].qtype = QType::Custom(1);
        sent.questions[0].qclass = QClass::Custom(1);
        let mut reply = response(1, Ipv4Addr::LOCALHOST, false);
        reply.questions[0].name = "EXAMPLE.com".parse().unwrap();
        assert!(questions_match(&sent, &reply));
        reply.questions[0].name = "example.net".parse().unwrap();
        assert!(!questions_match(&sent, &reply));
    }

    #[test]
    fn a_response_to_a_different_question_is_ignored() {
        let sock = MockDatagramSocket::new();
        let mut reply = response(0x1234, Ipv4Addr::LOCALHOST, false);
        reply.questions[0].qtype = QType::AAAA;
        sock.push_inbound(&reply.to_bytes().unwrap(), server());
        assert!(matches!(
            drive(
                &Resolver::new(server()).with_retries(0),
                &query(0x1234),
                sock
            ),
            Err(ResolveError::Timeout(1))
        ));
    }

    #[test]
    fn a_truncated_response_errors() {
        let sock = MockDatagramSocket::new();
        sock.push_inbound(
            &response(0x1234, Ipv4Addr::LOCALHOST, true)
                .to_bytes()
                .unwrap(),
            server(),
        );
        assert!(matches!(
            drive(&Resolver::new(server()), &query(0x1234), sock),
            Err(ResolveError::Truncated)
        ));
    }

    #[test]
    fn a_wrong_id_is_rejected_and_times_out() {
        // Response id 0x9999 doesn't echo the query's 0x1234 → ignored; no more inbound →
        // the retries exhaust and it times out (rather than accepting the spoofed answer).
        let sock = MockDatagramSocket::new();
        sock.push_inbound(
            &response(0x9999, Ipv4Addr::LOCALHOST, false)
                .to_bytes()
                .unwrap(),
            server(),
        );
        assert!(matches!(
            drive(
                &Resolver::new(server()).with_retries(0),
                &query(0x1234),
                sock
            ),
            Err(ResolveError::Timeout(1))
        ));
    }

    #[test]
    fn an_off_path_source_is_rejected() {
        let sock = MockDatagramSocket::new();
        let attacker: SocketAddr = "10.0.0.1:53".parse().unwrap();
        sock.push_inbound(
            &response(0x1234, Ipv4Addr::LOCALHOST, false)
                .to_bytes()
                .unwrap(),
            attacker,
        );
        assert!(matches!(
            drive(
                &Resolver::new(server()).with_retries(0),
                &query(0x1234),
                sock
            ),
            Err(ResolveError::Timeout(1))
        ));
    }

    #[test]
    fn no_response_times_out_after_all_attempts() {
        let sock = MockDatagramSocket::new(); // nothing queued → every recv is WouldBlock
        let err = drive(
            &Resolver::new(server()).with_retries(2),
            &query(0x1234),
            sock,
        )
        .unwrap_err();
        assert!(matches!(err, ResolveError::Timeout(3)));
    }
}
