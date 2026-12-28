//! Programs on a route, which has no kernel link.

use std::io;
use std::net::IpAddr;
use std::num::NonZeroU32;
use std::os::fd::AsFd;

use super::traffic::replaced;
use super::{ProgramError, ProgramFd};
use crate::sys::invalid;
use crate::sys::netlink::{Body, Socket, find, unique, word};
use crate::uapi::ProgramType;

/// Size of a `struct rtmsg`.
const MESSAGE: usize = 12;

/// Address families, as this structure has them.
#[allow(clippy::cast_possible_truncation, reason = "2 and 10")]
const INET: u8 = libc::AF_INET as u8;
#[allow(clippy::cast_possible_truncation, reason = "2 and 10")]
const INET6: u8 = libc::AF_INET6 as u8;

/// Attributes `RTA_ENCAP_TYPE` and `RTA_ENCAP`, which `libc` lacks for musl.
const ENCAP_KIND: u16 = 21;
const ENCAP: u16 = 22;

/// Kinds of encapsulation, `LWTUNNEL_ENCAP_BPF` and
/// `LWTUNNEL_ENCAP_SEG6_LOCAL`.
const ENCAP_BPF: u16 = 6;
const ENCAP_SEGMENT: u16 = 7;

/// Attributes of the program for received, sent and transmitted packets.
const PLACES: [u16; 3] = [1, 2, 3];

/// Attribute with the bytes to reserve before a transmitted packet.
const HEADROOM: u16 = 4;

/// Linux takes no more bytes than these, `LWT_BPF_MAX_HEADROOM`.
const MAX_HEADROOM: u16 = 256;

/// Attribute of a segment's program.
const SEGMENT: u16 = 8;

/// Action `SEG6_LOCAL_ACTION_END_BPF`.
const END_BPF: u32 = 15;

/// Attribute with the name of a program.
const NAME: u16 = 2;

/// Attribute with the nexthops of a route that has several.
const HOPS: u16 = 9;

/// Attribute of a route whose nexthop is an object of its own.
const HOP_ID: u16 = 30;

/// Metric that Linux gives an IPv6 route without one.
const METRIC: u32 = 1024;

/// How often to read all routes again while others change them.
const ATTEMPTS: u32 = 16;

/// A new route whose packets go through programs, in the main table of the
/// current network namespace.
///
/// The [kind](ProgramFd::kind) of each program decides what it sees:
///
/// | Program | Packets |
/// |---|---|
/// | [`#[lwt_in]`](crate::producer::lwt_in) | Received ones that take the route |
/// | [`#[lwt_out]`](crate::producer::lwt_out) | Sent and forwarded ones, after the `output` or `forward` hook of netfilter |
/// | [`#[lwt_xmit]`](crate::producer::lwt_xmit) | Those about to leave. It can change them and add headers |
/// | [`#[lwt_seg6local]`](crate::producer::lwt_seg6local) | IPv6 packets with this address as the present segment |
///
/// One route takes up to one of each of the first three, or a single one of
/// the last kind.
///
/// ```no_run
/// # use rsl_ebpf::program::{ProgramError, ProgramFd, Route};
/// # use std::net::Ipv4Addr;
/// # use std::num::NonZeroU32;
/// # fn attach(encapsulate: &ProgramFd, eth0: NonZeroU32) -> Result<(), ProgramError> {
/// let link = Route::new(Ipv4Addr::new(10, 1, 0, 0), 16, eth0)
///     .via(Ipv4Addr::new(192, 0, 2, 1))
///     .headroom(20)
///     .attach(&[encapsulate])?;
/// # link.detach()?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Route {
    /// First address of the destination.
    destination: IpAddr,

    /// Leading bits that a packet's address has to share with it.
    prefix: u8,

    /// Index of the network interface.
    interface: NonZeroU32,

    /// The next router.
    gateway: Option<IpAddr>,

    /// Rank among routes to the same destination.
    metric: Option<u32>,

    /// Bytes to reserve before a transmitted packet.
    headroom: u16,
}

impl Route {
    /// A route to all addresses that start with the first `prefix` bits of
    /// `destination`. The other bits have to be zero.
    #[must_use]
    pub fn new(destination: impl Into<IpAddr>, prefix: u8, interface: NonZeroU32) -> Self {
        Self {
            destination: destination.into(),
            prefix,
            interface,
            gateway: None,
            metric: None,
            headroom: 0,
        }
    }

    /// Send the packets to a router and not directly to their destination.
    #[must_use]
    pub fn via(mut self, gateway: impl Into<IpAddr>) -> Self {
        self.gateway = Some(gateway.into());
        self
    }

    /// Rank among routes to the same destination. The lowest wins. Without
    /// one Linux uses 0 for IPv4, which wins against every other route, and
    /// 1024 for IPv6.
    #[must_use]
    pub const fn metric(mut self, metric: u32) -> Self {
        self.metric = Some(metric);
        self
    }

    /// Bytes for the headers that an `lwt_xmit` program adds, at most 256.
    /// Linux lowers the MTU of the route by as much, so that the larger
    /// packets still fit the interface.
    #[must_use]
    pub const fn headroom(mut self, bytes: u16) -> Self {
        self.headroom = bytes;
        self
    }

    /// Add the route with verified programs on it.
    ///
    /// # Errors
    ///
    /// Rejects an unusable destination, other kinds of program, two of one
    /// kind and combinations that a route does not take. Returns errors of
    /// Linux, among them [`io::ErrorKind::AlreadyExists`] for a route to the
    /// same destination with the same metric.
    pub fn attach(self, programs: &[&ProgramFd]) -> Result<RouteLink, ProgramError> {
        self.check()?;
        let programs = Programs::new(programs, self.headroom)?;
        if programs.segment().is_some() && !self.destination.is_ipv6() {
            return Err(ProgramError::Choice("a segment with an IPv4 address"));
        }
        let body = self.body(&programs);
        let mut link = RouteLink {
            socket: Socket::open()?,
            _programs: programs,
            route: self,
            body,
            attached: true,
        };

        // The answer can get lost after Linux made the route. Dropping the
        // link then deletes it. After a refusal there is nothing to delete,
        // and asking for it can hit another route: Linux compares no names if
        // it cannot build the programs of the request.
        let flags = libc::NLM_F_CREATE | libc::NLM_F_EXCL;
        let result = link
            .socket
            .request(libc::RTM_NEWROUTE, flags, &link.body, &mut |_, _| ());
        link.attached = result.is_ok() || link.socket.unanswered();
        result?;
        Ok(link)
    }

    fn check(&self) -> Result<(), ProgramError> {
        let (bits, width) = match self.destination {
            IpAddr::V4(address) => (u128::from(address.to_bits()) << 96, 32),
            IpAddr::V6(address) => (address.to_bits(), 128),
        };
        if let Some(gateway) = self.gateway {
            if gateway.is_ipv6() != self.destination.is_ipv6() {
                return Err(ProgramError::Choice("a gateway of the other IP version"));
            }
        }
        if self.headroom > MAX_HEADROOM {
            return Err(invalid("more than 256 bytes of headroom").into());
        }
        let rest = bits.checked_shl(self.prefix.into()).unwrap_or(0);
        if self.prefix > width || rest != 0 {
            return Err(invalid("the prefix and the address do not fit").into());
        }
        Ok(())
    }

    fn metric_or_default(&self) -> u32 {
        // Linux takes zero for IPv6 as its default, and as any metric in a
        // request to delete.
        match self.metric.unwrap_or(0) {
            0 if self.destination.is_ipv6() => METRIC,
            metric => metric,
        }
    }

    /// The request that adds the route, and also the one that deletes it.
    fn body(&self, programs: &Programs) -> Body {
        let scope = if self.gateway.is_none() && self.destination.is_ipv4() {
            libc::RT_SCOPE_LINK
        } else {
            libc::RT_SCOPE_UNIVERSE
        };
        let mut message = [0; MESSAGE];
        message[0] = if self.destination.is_ipv6() {
            INET6
        } else {
            INET
        };
        message[1] = self.prefix;
        message[4] = libc::RT_TABLE_MAIN;
        message[5] = libc::RTPROT_STATIC;
        message[6] = scope;
        message[7] = libc::RTN_UNICAST;
        let mut body = Body::new(&message);
        body.bytes(libc::RTA_DST, &octets(self.destination));
        body.number(libc::RTA_OIF, self.interface.get());
        body.number(libc::RTA_PRIORITY, self.metric_or_default());
        if let Some(gateway) = self.gateway {
            body.bytes(libc::RTA_GATEWAY, &octets(gateway));
        }
        programs.describe(&mut body);
        body
    }

    /// Whether a request to delete this route could mean the one that Linux
    /// describes, and if so, whether it has programs of these names.
    fn compare(&self, body: &[u8], names: Names<'_>) -> Option<bool> {
        let attributes = body.get(MESSAGE..)?;
        let number = |id| find(attributes, &[id]).and_then(|value| word(value, 0));
        let destination = octets(self.destination);

        // The route to everywhere has no destination.
        let destination = (self.prefix != 0).then_some(&destination[..]);
        let same = body[1] == self.prefix
            // One for some senders only is another route.
            && body[2] == 0
            && body[5] == libc::RTPROT_STATIC
            && number(libc::RTA_TABLE).unwrap_or(body[4].into()) == u32::from(libc::RT_TABLE_MAIN)
            && find(attributes, &[libc::RTA_DST]) == destination
            && number(libc::RTA_PRIORITY).unwrap_or(0) == self.metric_or_default();
        if !same {
            return None;
        }

        // Linux does not look at the interface of such a route.
        if number(HOP_ID).is_some() {
            return Some(false);
        }
        let mut hops = Vec::new();
        if let Some(interface) = number(libc::RTA_OIF) {
            hops.push((interface, attributes));
        }
        let mut rest = find(attributes, &[HOPS]).unwrap_or_default();
        while let Some((interface, attributes, others)) = hop(rest) {
            hops.push((interface, attributes));
            rest = others;
        }
        let gateway = self.gateway.map(octets);
        hops.into_iter()
            .filter(|(interface, attributes)| {
                let found = find(attributes, &[libc::RTA_GATEWAY]);
                *interface == self.interface.get()
                    && (gateway.is_none() || found == gateway.as_deref())
            })
            .map(|(_, attributes)| self::names(attributes) == names)
            .reduce(|one, other| one || other)
    }
}

/// Split off a `struct rtnexthop`: its interface, its attributes and the rest.
fn hop(bytes: &[u8]) -> Option<(u32, &[u8], &[u8])> {
    let len = usize::from(u16::from_ne_bytes(*bytes.first_chunk()?));
    let attributes = bytes.get(8..len)?;
    let rest = bytes.get(len.next_multiple_of(4)..).unwrap_or_default();
    Some((word(bytes, 4)?, attributes, rest))
}

/// Names of the programs at each place of a route.
type Names<'a> = [Option<&'a [u8]>; 4];

fn octets(address: IpAddr) -> Vec<u8> {
    match address {
        IpAddr::V4(address) => address.octets().to_vec(),
        IpAddr::V6(address) => address.octets().to_vec(),
    }
}

/// Names of the programs of a route, each with a zero at its end.
fn names(attributes: &[u8]) -> Names<'_> {
    let [input, output, transmit] = PLACES;
    [input, output, transmit, SEGMENT].map(|place| find(attributes, &[ENCAP, place, NAME]))
}

/// The programs of one route, at the places that their kinds decide.
#[derive(Debug)]
struct Programs {
    /// Those for received, sent and transmitted packets, and for a segment.
    places: [Option<ProgramFd>; 4],

    /// What all of them are called on this route and on no other.
    name: String,

    /// Bytes to reserve before a transmitted packet.
    headroom: u16,
}

impl Programs {
    fn new(programs: &[&ProgramFd], headroom: u16) -> Result<Self, ProgramError> {
        let mut places = [None, None, None, None];
        for program in programs {
            let place = match program.kind()? {
                Some(ProgramType::LwtIn) => 0,
                Some(ProgramType::LwtOut) => 1,
                Some(ProgramType::LwtXmit) => 2,
                Some(ProgramType::LwtSeg6local) => 3,
                _ => return Err(ProgramError::Mismatch),
            };
            if places[place].replace(program.try_clone()?).is_some() {
                return Err(ProgramError::Choice("two programs of one kind"));
            }
        }
        let programs = Self {
            places,
            name: unique()?,
            headroom,
        };
        let others = programs.places[..3].iter().any(Option::is_some);
        if programs.segment().is_some() && (others || headroom != 0) {
            return Err(ProgramError::Choice("a segment together with others"));
        }
        if programs.segment().is_none() && !others {
            return Err(ProgramError::Choice("no program"));
        }
        Ok(programs)
    }

    fn segment(&self) -> Option<&ProgramFd> {
        self.places[3].as_ref()
    }

    /// Fill in the encapsulation of a route.
    fn describe(&self, body: &mut Body) {
        let program = |body: &mut Body, place, program: &ProgramFd| {
            body.nested(place, |body| {
                body.descriptor(1, program.as_fd());
                body.text(NAME, &self.name);
            });
        };

        let kind = if self.segment().is_some() {
            ENCAP_SEGMENT
        } else {
            ENCAP_BPF
        };
        body.bytes(ENCAP_KIND, &kind.to_ne_bytes());
        body.nested(ENCAP, |body| {
            if let Some(segment) = self.segment() {
                body.number(1, END_BPF);
                program(body, SEGMENT, segment);
                return;
            }
            for (place, entry) in PLACES.into_iter().zip(&self.places) {
                if let Some(entry) = entry {
                    program(body, place, entry);
                }
            }
            if self.headroom != 0 {
                body.number(HEADROOM, self.headroom.into());
            }
        });
    }
}

/// A route with programs. Dropping this deletes the route.
///
/// Linux has no link for such a program. The route therefore stays if the
/// process ends without dropping this value, for example after a signal, and
/// this value cannot be pinned. Deletion needs `CAP_NET_ADMIN` again.
///
/// A route that another tool put in the place of this one stays, unless the
/// tool does so for IPv6 while this is being deleted. Deletion works in the network namespace of the attachment, whatever the current
/// one is.
#[derive(Debug)]
#[must_use = "dropping this deletes the route"]
pub struct RouteLink {
    /// Socket in the namespace of the route.
    socket: Socket,

    /// Keeps the descriptors in `body` valid.
    _programs: Programs,

    /// What was asked for.
    route: Route,

    /// The request that made it.
    body: Body,

    /// Not deleted yet.
    attached: bool,
}

impl RouteLink {
    /// Delete the route and report a failure, which dropping would hide.
    ///
    /// # Errors
    ///
    /// Returns errors of Linux. The kind is [`io::ErrorKind::NotFound`] if
    /// the route is gone or has other programs now. It is
    /// [`io::ErrorKind::ResourceBusy`] if an IPv6 route of another tool fits
    /// a request to delete as well and comes first.
    pub fn detach(mut self) -> io::Result<()> {
        self.attached = false;
        self.remove()
    }

    fn remove(&mut self) -> io::Result<()> {
        // For IPv4 Linux itself compares the names. For IPv6 it deletes the
        // first route that fits the rest of the request.
        if self.route.destination.is_ipv6() {
            self.find()?;
        }
        self.socket
            .request(libc::RTM_DELROUTE, 0, &self.body, &mut |_, _| ())
    }

    /// Require that a request to delete would hit this IPv6 route.
    fn find(&mut self) -> io::Result<()> {
        let mut message = [0; MESSAGE];
        message[0] = INET6;
        message[4] = libc::RT_TABLE_MAIN;
        message[5] = libc::RTPROT_STATIC;
        let all = Body::new(&message);
        let names = names(self.body.attributes(MESSAGE));
        let mut attempts = 0;
        loop {
            let mut candidates = Vec::new();
            let mut each = |_, body: &[u8]| candidates.extend(self.route.compare(body, names));
            let flags = libc::NLM_F_DUMP;
            let result = self
                .socket
                .request(libc::RTM_GETROUTE, flags, &all, &mut each);
            attempts += 1;
            match result {
                // Other routes changed while Linux wrote the list.
                Err(error) if error.kind() == io::ErrorKind::Interrupted && attempts < ATTEMPTS => {
                }
                Err(error) => return Err(error),
                Ok(()) if candidates.first() == Some(&true) => return Ok(()),
                Ok(()) if candidates.contains(&true) => {
                    return Err(io::Error::new(
                        io::ErrorKind::ResourceBusy,
                        "a similar route comes first, which Linux would delete instead",
                    ));
                }

                // Changes can hide a route from the list, and Linux does not
                // tell.
                Ok(()) if attempts < ATTEMPTS => {}
                Ok(()) => return Err(replaced()),
            }
        }
    }
}

impl Drop for RouteLink {
    fn drop(&mut self) {
        if self.attached {
            let _ = self.remove();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv6Addr;

    const NETWORK: Ipv6Addr = Ipv6Addr::new(0xfd09, 0, 0, 0, 0, 0, 0, 0);
    const ONE: Ipv6Addr = Ipv6Addr::new(0xfd05, 0, 0, 0, 0, 0, 0, 1);
    const TWO: Ipv6Addr = Ipv6Addr::new(0xfd05, 0, 0, 0, 0, 0, 0, 2);

    fn route() -> Route {
        Route::new(NETWORK, 16, NonZeroU32::MIN)
    }

    fn encapsulation(body: &mut Body, name: &str) {
        body.nested(ENCAP, |body| {
            body.nested(PLACES[1], |body| body.text(NAME, name));
        });
    }

    /// What Linux says about a route before its nexthops.
    fn listed(metric: u32) -> Body {
        let mut message = [0; MESSAGE];
        (message[0], message[1], message[4], message[5]) = (INET6, 16, 254, 4);
        let mut body = Body::new(&message);
        body.bytes(libc::RTA_DST, &NETWORK.octets());
        body.number(libc::RTA_PRIORITY, metric);
        body
    }

    /// Several nexthops, each with an interface, a gateway and a name.
    fn hops(all: &[(u32, Ipv6Addr, &str)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (interface, gateway, name) in all {
            let mut body = Body::new(&[]);
            body.bytes(libc::RTA_GATEWAY, &gateway.octets());
            encapsulation(&mut body, name);
            let attributes = body.attributes(0);
            let len = u16::try_from(attributes.len() + 8).unwrap();
            bytes.extend(len.to_ne_bytes());
            bytes.extend([0; 2]);
            bytes.extend(interface.to_ne_bytes());
            bytes.extend(attributes);
        }
        bytes
    }

    fn compare(route: Route, listed: &Body) -> Option<bool> {
        let mut ours = Body::new(&[]);
        encapsulation(&mut ours, "ours");
        route.compare(listed.attributes(0), names(ours.attributes(0)))
    }

    #[test]
    fn a_route_is_known_by_its_names() {
        for (name, metric, interface, expected) in [
            ("ours", METRIC, 1, Some(true)),
            ("theirs", METRIC, 1, Some(false)),
            ("ours", 5, 1, None),
            ("ours", METRIC, 2, None),
        ] {
            let mut body = listed(metric);
            body.number(libc::RTA_OIF, interface);
            encapsulation(&mut body, name);
            assert_eq!(compare(route(), &body), expected, "{name} {metric}");
        }
        assert_eq!(route().compare(&[0; 4], [None; 4]), None);
    }

    #[test]
    fn a_route_for_some_senders_is_another_one() {
        let mut body = listed(METRIC).attributes(0).to_vec();
        body[2] = 64;
        let mut body = Body::new(&body);
        body.number(libc::RTA_OIF, 1);
        assert_eq!(compare(route(), &body), None);
    }

    #[test]
    fn a_nexthop_object_could_be_deleted_instead() {
        let mut body = listed(METRIC);
        body.number(libc::RTA_OIF, 2);
        body.number(HOP_ID, 7);
        assert_eq!(compare(route(), &body), Some(false));
    }

    #[test]
    fn one_of_several_nexthops_is_found_by_its_gateway() {
        let mut body = listed(METRIC);
        body.bytes(HOPS, &hops(&[(1, TWO, "theirs"), (1, ONE, "ours")]));
        assert_eq!(compare(route().via(ONE), &body), Some(true));
        assert_eq!(compare(route().via(TWO), &body), Some(false));
        assert_eq!(compare(route().via(NETWORK), &body), None);
    }

    #[test]
    fn a_gateway_has_the_version_of_the_destination() {
        assert!(route().via(ONE).check().is_ok());
        for route in [
            route().via([10, 5, 0, 1]),
            Route::new([10, 9, 0, 0], 16, NonZeroU32::MIN).via(ONE),
        ] {
            assert!(matches!(route.check(), Err(ProgramError::Choice(_))));
        }
    }

    #[test]
    fn the_prefix_covers_the_address() {
        let new = |address: [u8; 4], prefix| Route::new(address, prefix, NonZeroU32::MIN);
        for (route, good) in [
            (new([0; 4], 0), true),
            (new([10, 9, 0, 0], 16), true),
            (new([10, 9, 0, 1], 32), true),
            (new([10, 9, 0, 1], 31), false),
            (new([10, 9, 0, 0], 33), false),
            (Route::new(ONE, 128, NonZeroU32::MIN), true),
            (Route::new(ONE, 129, NonZeroU32::MIN), false),
            (Route::new(ONE, 0, NonZeroU32::MIN), false),
        ] {
            assert_eq!(route.check().is_ok(), good, "{route:?}");
        }
        assert!(route().headroom(256).check().is_ok());
        assert!(route().headroom(257).check().is_err());
    }
}
