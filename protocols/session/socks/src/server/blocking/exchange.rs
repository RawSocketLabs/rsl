//! Configured blocking exchange, authorization, and connection stages.
// --- Standard library ---
use std::{net::SocketAddr, time::Duration};
use std::{
    net::{TcpStream, ToSocketAddrs},
    time::Instant,
};

// --- Internal modules ---
use super::{Connected, Server};
use crate::io::blocking::{Deadline, deadline, remaining};
use crate::server::resolve::domain_name;
use crate::v5::{
    Endpoint,
    server::blocking::{Request, exchange},
};
use crate::{Connection, Stream, error::Error, server::ServerConfig};
use crate::{
    Destination, Version,
    server::policy::{Operation, RequestInfo},
};
fn resolve(destination: &Destination) -> Result<Vec<SocketAddr>, Error> {
    match destination {
        Destination::Ip { address, port } => Ok(vec![SocketAddr::from((*address, *port))]),
        Destination::Domain { name, port } => {
            Ok((domain_name(name)?, *port).to_socket_addrs()?.collect())
        }
    }
}

fn dial(addresses: Vec<SocketAddr>, until: Instant) -> Result<TcpStream, Error> {
    let mut error = Error::InvalidEndpoint;
    for address in addresses {
        match TcpStream::connect_timeout(&address, remaining(until)?) {
            Ok(stream) => return Ok(stream),
            Err(cause) => error = cause.into(),
        }
    }
    Err(error)
}

impl Server {
    /// Authenticate and receive a TCP request under the configured handshake deadline.
    /// No destination is authorized or connected, and no success reply is sent yet.
    /// The supplied socket must be in blocking mode.
    ///
    /// ```no_run
    /// # use socks::{Server, server::policy::ServerAuth, server::ServerConfig};
    /// # use std::net::TcpStream;
    /// # fn example(stream: TcpStream) -> Result<(), socks::error::Error> {
    /// // Limit this server to loopback destinations.
    /// let server = Server::configure()
    ///     .protocols([socks::Version::V5])
    ///     .policy(socks::server::policy::Policy::new(ServerAuth::no_authentication(),
    ///         |context| context.target.ip().is_loopback()))
    ///     .blocking()
    ///     .build()?;
    ///
    /// // Authenticate, authorize the target, then establish the upstream connection.
    /// let connection = server.exchange(stream)?.authorize()?.connect()?;
    ///
    /// // Hand both sides to application I/O, keeping the client's Stream wrapper.
    /// let (client, target) = connection.into_parts();
    /// # drop((client, target));
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    /// Returns terminal TCP, codec, authentication, or request errors. Owned
    /// sockets are dropped on failure. TCP handshake timeouts are cleared on success.
    pub fn exchange(&self, stream: TcpStream) -> Result<Exchange<'_>, Error> {
        let peer = stream.peer_addr()?;
        let request = match self.config.protocol() {
            Version::V5 => exchange(
                Deadline {
                    stream,
                    deadline: deadline(self.config.limits.handshake)?,
                },
                self.config.policy.authentication(),
            )?
            .without_deadline()?,
        };
        let info = RequestInfo {
            version: self.config.protocol(),
            authentication: request.authentication(),
            operation: Operation::Connect,
            destination: request.destination().clone().into(),
        };
        Ok(Exchange {
            info,
            request,
            peer,
            config: &self.config,
        })
    }
}

/// A received request associated with the server's destination policy.
/// Authentication has completed; destination authorization and dialing have not.
///
/// The managed path cannot dial before authorization:
/// ```compile_fail
/// use socks::{server::blocking::Server, error::Error};
/// fn bypass(server: &Server, stream: std::net::TcpStream) -> Result<(), Error> {
///     let _connection = server.exchange(stream)?.connect()?;
///     Ok(())
/// }
/// ```
#[must_use = "authorize the exchange or take the request for manual handling"]
pub struct Exchange<'a> {
    /// Authenticated client request awaiting authorization.
    request: Request<TcpStream>,

    /// Facts passed to the destination policy.
    info: RequestInfo,

    /// Address of the incoming TCP peer.
    peer: SocketAddr,

    /// Shared server policy and limits applied to this exchange.
    config: &'a ServerConfig,
}

impl<'a> Exchange<'a> {
    /// The requested destination, before any local resolution.
    #[must_use]
    pub fn destination(&self) -> &Destination {
        &self.info.destination
    }

    /// Protocol and authentication facts supplied to the shared policy.
    #[must_use]
    pub fn request(&self) -> &RequestInfo {
        &self.info
    }

    /// Take manual ownership of authorization, dialing, replies, and deadlines.
    /// No success reply is sent. Prefetched input stays with the request.
    #[must_use]
    pub fn into_request(self) -> Request<TcpStream> {
        self.request
    }

    /// Resolve once and retain only numeric addresses permitted by explicit policy.
    /// System DNS is synchronous, uncancellable, and outside the connection budget.
    /// The budget then spans policy evaluation, caller delay, and all dial attempts.
    /// Authorization is a snapshot; policy is not rerun during `connect`.
    ///
    /// # Errors
    /// Attempts a bounded failure reply on resolution or authorization failure.
    /// A reply I/O error takes precedence over the original error. Failures are terminal.
    pub fn authorize(self) -> Result<Authorized<'a>, Error> {
        let result = (|| {
            let addresses = resolve(self.destination())?;
            let until = deadline(self.config.limits.connect)?;
            let addresses = self
                .config
                .policy
                .authorize_addresses(self.peer, &self.info, addresses);
            remaining(until)?;
            Ok((addresses?, until))
        })();
        match result {
            Ok((addresses, until)) => Ok(Authorized {
                exchange: self,
                addresses,
                until,
            }),
            Err(error) => self.fail(error),
        }
    }

    /// Send a bounded failure reply, preserving its I/O error ahead of the original cause.
    pub(super) fn fail<T>(self, error: Error) -> Result<T, Error> {
        self.request
            .bounded(self.config.limits.handshake.min(Duration::from_secs(10)))?
            .send_failure(error.reply_code())?;
        Err(error)
    }

    /// Acknowledge success once and retain prefetched bytes for application I/O.
    pub(super) fn succeed(self, bound: Endpoint) -> Result<Stream<TcpStream>, Error> {
        let stream = self
            .request
            .bounded(self.config.limits.handshake.min(Duration::from_secs(10)))?
            .send_success(bound)?;
        let (stream, buffered) = stream.into_parts();
        stream.stream.set_read_timeout(None)?;
        stream.stream.set_write_timeout(None)?;
        Ok(Stream::from_parts(stream.stream, buffered))
    }
}

/// An authorized request with immutable numeric targets and an absolute dial deadline.
/// Only this stage exposes the configured server's outbound `connect` operation.
///
/// The connection attempt consumes the authorization; it cannot be reused:
/// ```compile_fail
/// use socks::{server::blocking::Authorized, error::Error};
/// fn twice(request: Authorized<'_>) -> Result<(), Error> {
///     let _first = request.connect()?;
///     let _second = request.connect()?;
///     Ok(())
/// }
/// ```
#[must_use = "connect the authorized request or drop it to close the client"]
pub struct Authorized<'a> {
    /// Client exchange retained until the outbound result is known.
    exchange: Exchange<'a>,

    /// Permitted numeric destinations in dial order.
    addresses: Vec<SocketAddr>,

    /// Absolute deadline for dialing those destinations.
    until: Instant,
}

impl<'a> Authorized<'a> {
    /// Dial a retained permitted address and acknowledge its actual local endpoint.
    /// Returns both connected sides without starting a relay or resolving again.
    ///
    /// # Errors
    /// Attempts a bounded failure reply if dialing fails or its budget expired.
    /// A reply error takes precedence; all failures close owned transports.
    pub fn connect(self) -> Result<Connection<TcpStream>, Error> {
        self.dial()?.send_success()
    }

    /// Dial a permitted target without acknowledging success to the client yet.
    /// Uses the original authorization deadline and never resolves the address again.
    /// Call `Connected::send_success` after registering or inspecting the target.
    ///
    /// # Errors
    /// Attempts a bounded failure reply on dialing/address errors; a reply error takes
    /// precedence. Owned sockets are closed on failure.
    pub fn dial(self) -> Result<Connected<'a>, Error> {
        let result = (|| {
            let target = dial(self.addresses, self.until)?;
            let bound = target.local_addr()?.into();
            Ok((target, bound))
        })();
        match result {
            Ok((target, bound)) => Ok(Connected {
                exchange: self.exchange,
                target,
                bound,
            }),
            Err(error) => self.exchange.fail(error),
        }
    }
}
