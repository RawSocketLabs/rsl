//! L3 — raw IPv4 via `rustix` (`IPPROTO_RAW` ⇒ `IP_HDRINCL`). The caller supplies the whole
//! IP datagram (header + payload); the kernel builds only the link layer. Needs `CAP_NET_RAW`.

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::OwnedFd;

use rustix::net::{AddressFamily, SendFlags, SocketFlags, SocketType, ipproto, socket_with};

use crate::{Layer, OpenError, Protocol, ProtocolExt, RawIo};

/// A raw IPv4 socket (`IPPROTO_RAW`): you provide the entire IP datagram; the kernel adds
/// only L2. Requires `CAP_NET_RAW` — the dual-use rung where forged IP headers reach the wire.
///
/// Check [`capabilities`](crate::capabilities) first; without the privilege, `open` returns
/// [`OpenError::PermissionDenied`].
///
/// **Send-only.** Linux never delivers incoming packets to an `IPPROTO_RAW` socket (raw(7)),
/// so [`RawIo::recv`] returns [`io::ErrorKind::Unsupported`] rather than blocking forever. To
/// observe traffic, receive on a `LinkSocket` (`link` feature) instead.
///
/// ```no_run
/// use rawsock::{NetworkSocket, RawIo, capabilities};
/// use std::net::Ipv4Addr;
///
/// # fn datagram() -> Vec<u8> { Vec::new() }
/// if capabilities().network {
///     let mut sock = NetworkSocket::open()?;
///     sock.connect(Ipv4Addr::LOCALHOST)?;
///     // `datagram()` is the caller's complete IPv4 header + payload, sent verbatim.
///     sock.send_raw(&datagram())?;
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct NetworkSocket {
    /// Owned IPv4 raw socket for the lifetime of this handle.
    fd: OwnedFd,
}

impl NetworkSocket {
    /// Open a raw IPv4 socket.
    ///
    /// # Errors
    /// [`OpenError::PermissionDenied`] without `CAP_NET_RAW`; otherwise [`OpenError::Io`].
    pub fn open() -> Result<Self, OpenError> {
        let fd = socket_with(
            AddressFamily::INET,
            SocketType::RAW,
            SocketFlags::empty(),
            Some(ipproto::RAW),
        )
        .map_err(io::Error::from)?;
        Ok(Self { fd })
    }

    /// Set the default destination for [`send`](Self::send). A raw IP socket ignores the port;
    /// the kernel routes by the datagram's own destination address (which should match `dst`).
    ///
    /// # Errors
    /// Any connect failure ([`io::Error`]).
    pub fn connect(&self, dst: Ipv4Addr) -> io::Result<()> {
        rustix::net::connect(&self.fd, &SocketAddrV4::new(dst, 0)).map_err(Into::into)
    }

    /// Encode `p` (compliant) and transmit the datagram.
    ///
    /// # Errors
    /// Any transmit failure ([`io::Error`]).
    pub fn send(&mut self, p: &impl Protocol) -> io::Result<usize> {
        self.send_raw(&p.encode())
    }
}

impl RawIo for NetworkSocket {
    fn send_raw(&mut self, bytes: &[u8]) -> io::Result<usize> {
        rustix::net::send(&self.fd, bytes, SendFlags::empty()).map_err(Into::into)
    }
    /// Always [`io::ErrorKind::Unsupported`]: an `IPPROTO_RAW` socket is send-only (raw(7)), so
    /// a real `recv` would block forever. See [`NetworkSocket`].
    fn recv(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "IPPROTO_RAW sockets are send-only (raw(7)); receive on a link-layer socket",
        ))
    }
    fn layer(&self) -> Layer {
        Layer::Network
    }
}
