// --- Standard library ---
use std::{
    collections::VecDeque,
    mem,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

// --- Workspace dependencies ---
use mio::{Interest, Token, net::TcpStream};

// --- Internal modules ---
use super::{
    relay::{Prepared, Relay},
    resolver::Resolver,
};
use crate::{
    Destination, Version,
    error::Error,
    io::mio::{Connector, deadline, remaining},
    server::{
        ServerConfig,
        policy::{Operation, RequestInfo},
    },
    v5::server::mio::{Exchange, Stage},
};

/// Progress of one incoming proxy session.
enum State {
    /// Reading or writing the client handshake.
    Exchange,

    /// Waiting for destination address resolution.
    Resolving,

    /// Trying resolved destination addresses within the dial deadline.
    Connecting {
        /// Current nonblocking dial attempt, if one is in flight.
        connector: Option<Connector>,

        /// Remaining candidate addresses in attempt order.
        addresses: VecDeque<SocketAddr>,

        /// Most recent connection failure, retained for exhaustion of the address list.
        last: Option<Error>,
    },

    /// Writing the final SOCKS reply before handoff or closure.
    Reply {
        /// Prepared relay state for a success reply, absent for a failure reply.
        target: Option<Prepared>,
    },

    /// Forwarding data between client and target.
    Relay(Relay),

    /// Terminal session ready for removal.
    Complete,
}

/// One client session driven by the proxy poll loop.
pub(super) struct Entry {
    /// Handshake state retained until the stream is handed to the relay.
    exchange: Option<Exchange<TcpStream>>,

    /// Remote socket address of the incoming client.
    peer: SocketAddr,

    /// Authenticated request facts retained for authorization.
    request: Option<RequestInfo>,

    /// Current stage of negotiation, dialing or relaying.
    state: State,

    /// Absolute deadline for the current stage.
    pub(super) until: Instant,

    /// Readiness currently registered for the client socket.
    pub(super) client_interest: Option<Interest>,

    /// Readiness currently registered for the target socket.
    pub(super) target_interest: Option<Interest>,

    /// Poll token assigned to the current target.
    pub(super) target_token: Option<Token>,

    /// The previous target registration must be retired.
    pub(super) target_replaced: bool,

    /// A target readiness event is available for this turn.
    pub(super) target_ready: bool,

    /// The session already has an entry in the ready queue.
    pub(super) queued: bool,

    /// Completed lookup awaiting consumption by the session.
    resolved: Option<Result<Vec<SocketAddr>, Error>>,

    /// Cancellation flag of a queued lookup, set when the session stops waiting for it.
    lookup: Option<Arc<AtomicBool>>,

    /// Session identifier used to correlate resolver replies.
    id: usize,
}

impl Entry {
    pub(super) fn new(
        id: usize,
        stream: TcpStream,
        peer: SocketAddr,
        config: &ServerConfig,
    ) -> Result<Self, Error> {
        let exchange = match config.protocol() {
            Version::V5 => Exchange::new(stream, config.policy.authentication().clone()),
        };
        Ok(Self {
            exchange: Some(exchange),
            peer,
            request: None,
            state: State::Exchange,
            until: deadline(Instant::now(), config.limits.handshake)?,
            client_interest: None,
            target_interest: None,
            target_token: None,
            target_replaced: false,
            target_ready: false,
            queued: false,
            resolved: None,
            lookup: None,
            id,
        })
    }

    // Late answers must not revive an entry that has already left resolution.
    pub(super) fn accept_resolution(&mut self, addresses: Result<Vec<SocketAddr>, Error>) -> bool {
        if matches!(self.state, State::Resolving) {
            self.lookup = None;
            self.resolved = Some(addresses);
            true
        } else {
            false
        }
    }

    fn exchange(&mut self) -> Result<&mut Exchange<TcpStream>, Error> {
        self.exchange.as_mut().ok_or(Error::InvalidState)
    }
    pub(super) fn complete(&self) -> bool {
        matches!(self.state, State::Complete)
    }

    /// Tell the resolver a queued lookup is no longer wanted.
    fn cancel_lookup(&mut self) {
        if let Some(cancelled) = self.lookup.take() {
            cancelled.store(true, Ordering::Release);
        }
    }

    fn fail(&mut self, error: Error, config: &ServerConfig) -> Result<bool, Error> {
        self.cancel_lookup();
        self.exchange()?.fail(error)?;
        self.state = State::Reply { target: None };
        self.until = deadline(
            Instant::now(),
            config.limits.handshake.min(Duration::from_secs(10)),
        )?;
        // Any previous target has been dropped; retire its token before reuse.
        self.target_replaced = true;
        Ok(true)
    }

    fn authorize(
        &mut self,
        addresses: Result<Vec<SocketAddr>, Error>,
        config: &ServerConfig,
    ) -> Result<bool, Error> {
        let result = addresses.and_then(|addresses| {
            let peer = self.peer;
            let request = self.request.as_ref().ok_or(Error::InvalidState)?;
            config.policy.authorize_addresses(peer, request, addresses)
        });
        // Callback elapsed time counts, including when it denies every candidate.
        let result = remaining(self.until, Instant::now()).and(result);
        match result {
            Ok(addresses) => {
                self.state = State::Connecting {
                    connector: None,
                    addresses: addresses.into(),
                    last: None,
                };
                Ok(true)
            }
            Err(error) => self.fail(error, config),
        }
    }

    pub(super) fn advance(
        &mut self,
        config: &ServerConfig,
        resolver: &Resolver,
    ) -> Result<bool, Error> {
        if let Err(error) = remaining(self.until, Instant::now()) {
            return if matches!(self.state, State::Resolving | State::Connecting { .. }) {
                self.fail(error, config)
            } else {
                Err(error)
            };
        }
        match &mut self.state {
            State::Exchange => {
                let stage = self.exchange()?.advance()?;
                remaining(self.until, Instant::now())?;
                match stage {
                    Stage::Requested => {
                        self.until = deadline(Instant::now(), config.limits.connect)?;
                        let destination = self
                            .exchange()?
                            .destination()
                            .ok_or(Error::InvalidState)?
                            .clone();
                        let destination: Destination = destination.into();
                        self.request = Some(RequestInfo {
                            version: config.protocol(),
                            authentication: self
                                .exchange()?
                                .authentication()
                                .ok_or(Error::InvalidState)?,
                            operation: Operation::Connect,
                            destination,
                        });
                        let destination = &self
                            .request
                            .as_ref()
                            .ok_or(Error::InvalidState)?
                            .destination;
                        if let Some(address) = destination.socket_addr() {
                            self.authorize(Ok(vec![address]), config)
                        } else {
                            match resolver.submit(self.id, destination.clone()) {
                                Ok(cancelled) => {
                                    self.lookup = Some(cancelled);
                                    self.state = State::Resolving;
                                    Ok(false)
                                }
                                Err(error) => self.fail(error, config),
                            }
                        }
                    }
                    _ => Ok(self.exchange()?.needs_advance()),
                }
            }
            State::Resolving => {
                if let Some(result) = self.resolved.take() {
                    self.authorize(result, config)
                } else {
                    Ok(false)
                }
            }
            State::Connecting { .. } => self.connect(config),
            State::Reply { .. } => {
                let stage = self.exchange()?.advance()?;
                remaining(self.until, Instant::now())?;
                match stage {
                    Stage::Established => {
                        let client = self.exchange()?.take_stream().ok_or(Error::InvalidState)?;
                        let State::Reply {
                            target: Some(target),
                        } = mem::replace(&mut self.state, State::Complete)
                        else {
                            return Err(Error::InvalidState);
                        };
                        self.state = State::Relay(target.into_relay(client));
                        self.exchange = None;
                        self.until = deadline(Instant::now(), config.limits.relay)?;
                        Ok(true) // Drain any buffered prefix without waiting for a socket edge.
                    }
                    Stage::Rejected => {
                        self.state = State::Complete;
                        Ok(false)
                    }
                    _ => Ok(self.exchange()?.needs_advance()),
                }
            }
            State::Relay(relay) => {
                let again = relay.advance()?;
                if relay.complete() {
                    self.state = State::Complete;
                }
                Ok(again)
            }
            State::Complete => Ok(false),
        }
    }

    fn connect(&mut self, config: &ServerConfig) -> Result<bool, Error> {
        let State::Connecting {
            connector,
            addresses,
            last,
        } = &mut self.state
        else {
            return Err(Error::InvalidState);
        };
        if let Some(pending) = connector {
            if !mem::take(&mut self.target_ready) {
                return Ok(false);
            }
            match pending.advance() {
                Ok(false) => return Ok(false),
                Ok(true) => {
                    let target = pending.take_stream().ok_or(Error::InvalidState)?;
                    let prepared = target
                        .local_addr()
                        .map(Into::into)
                        .and_then(|bound| Prepared::new(target).map(|target| (target, bound)));
                    let (target, bound) = match prepared {
                        Ok(prepared) => prepared,
                        Err(error) => return self.fail(error.into(), config),
                    };
                    if let Err(error) = remaining(self.until, Instant::now()) {
                        return self.fail(error, config);
                    }
                    if let Err(error) = self.exchange()?.send_success(bound) {
                        return self.fail(error, config);
                    }
                    self.state = State::Reply {
                        target: Some(target),
                    };
                    self.until = deadline(
                        Instant::now(),
                        config.limits.handshake.min(Duration::from_secs(10)),
                    )?;
                    return Ok(true);
                }
                Err(error) => {
                    *last = Some(error);
                    *connector = None;
                    self.target_replaced = true;
                }
            }
        }
        while let Some(address) = addresses.pop_front() {
            match Connector::new(address, self.until) {
                Ok(pending) => {
                    *connector = Some(pending);
                    return Ok(false);
                }
                Err(error) => *last = Some(error),
            }
        }
        let error = last.take().unwrap_or(Error::InvalidEndpoint);
        self.fail(error, config)
    }

    pub(super) fn interests(&self) -> (Option<Interest>, Option<Interest>) {
        match &self.state {
            State::Exchange | State::Reply { .. } => {
                (self.exchange.as_ref().and_then(Exchange::interest), None)
            }
            State::Connecting { connector, .. } => {
                (None, connector.as_ref().map(|_| Interest::WRITABLE))
            }
            State::Relay(relay) => relay.interests(),
            _ => (None, None),
        }
    }

    pub(super) fn client(&mut self) -> Result<&mut TcpStream, Error> {
        if let State::Relay(relay) = &mut self.state {
            Ok(relay.client.get_mut())
        } else {
            self.exchange
                .as_mut()
                .ok_or(Error::InvalidState)?
                .transport_mut()
        }
    }

    pub(super) fn target(&mut self) -> Option<&mut TcpStream> {
        match &mut self.state {
            State::Connecting { connector, .. } => connector.as_mut()?.transport_mut().ok(),
            State::Reply { target } => target.as_mut().map(|prepared| &mut prepared.target),
            State::Relay(relay) => Some(&mut relay.target),
            _ => None,
        }
    }
}

impl Drop for Entry {
    /// A session that closes while resolving releases its queued lookup.
    fn drop(&mut self) {
        self.cancel_lookup();
    }
}
