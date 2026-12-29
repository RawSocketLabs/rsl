//! Attach programs that have no kernel links: to classic traffic control
//! and to routes. Remove them, and leave alone what others put there.

use std::ffi::CString;
use std::fs;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
use std::num::{NonZeroU16, NonZeroU32};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::thread;
use std::time::Duration;

use rsl_ebpf::program::{ProgramError, ProgramFd, Route, RouteLink, Traffic, TrafficLink};

use super::helpers::App;
use super::network::{NEW, attribute, check, create, enable_pair, routing, send};
use super::{Result, part, present};

/// Protocol numbers that the programs note.
const IPV4: u64 = 0x0800;
const IPV6: u64 = 0x86dd;

/// Addresses of the interface and of nobody behind it.
const HERE4: Ipv4Addr = Ipv4Addr::new(10, 5, 0, 1);
const NEAR4: Ipv4Addr = Ipv4Addr::new(10, 5, 0, 2);
const HERE6: Ipv6Addr = Ipv6Addr::new(0xfd05, 0, 0, 0, 0, 0, 0, 1);
const NEAR6: Ipv6Addr = Ipv6Addr::new(0xfd05, 0, 0, 0, 0, 0, 0, 2);

const PROGRAMS: [&str; 8] = [
    "through",
    "stop",
    "act",
    "received",
    "sent",
    "other",
    "transmitted",
    "segment",
];

/// A pair of interfaces.
#[derive(Clone, Copy)]
pub(super) struct Pair {
    /// Name of the first end.
    name: &'static str,

    pub(super) here: NonZeroU32,
    pub(super) there: NonZeroU32,
}

/// Make a pair of interfaces with addresses in two networks.
pub(super) fn pair(name: &'static str, four: Ipv4Addr, six: Ipv6Addr) -> Result<Pair> {
    let before = interfaces()?;
    let first = CString::new(name)?;
    create("veth", &first)?;
    let other = interfaces()?
        .into_iter()
        .find(|other| other != name && !before.contains(other))
        .ok_or("missing the other end")?;
    let [here, there] = enable_pair([&first, &CString::new(other)?])?;

    // Another test turns this off for new interfaces.
    fs::write(format!("/proc/sys/net/ipv6/conf/{name}/disable_ipv6"), "0")?;
    address(here, four.into(), 24)?;
    address(here, six.into(), 64)?;
    Ok(Pair { name, here, there })
}

/// Whether these modules are there. A run of only this test needs them.
pub(super) fn modules(names: &[&str], test: &str) -> Result<bool> {
    for name in names {
        if !present(name)? {
            let message = format!("not tested without {name}: {test}");
            if !Path::new("/latency.o").try_exists()? {
                return Err(message.into());
            }
            writeln!(io::stdout(), "{message}")?;
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn run() -> Result<()> {
    if !modules(&["veth"], "programs on routes")? {
        return Ok(());
    }
    let pair = pair("rsltc", HERE4, HERE6)?;
    let mut app = App::open("netlink")?;
    for name in PROGRAMS {
        app.object
            .program_mut(name)
            .ok_or("missing program")?
            .load()
            .map_err(|error| format!("loading {name}: {error}"))?;
    }
    let needed = ["sch_ingress", "cls_bpf", "cls_matchall", "act_bpf"];
    if modules(&needed, "classic traffic control")? {
        part("netlink: traffic", || traffic(&app, pair))?;
        part("netlink: replaced_filter", || replaced_filter(&app, pair))?;
        part("netlink: legacy", || legacy(&app, pair))?;
    }

    fs::write("/proc/sys/net/ipv4/ip_forward", "1")?;
    fs::write("/proc/sys/net/ipv6/conf/all/forwarding", "1")?;
    part("netlink: refused", || refused(&app, pair))?;
    part("netlink: sending", || sending(&app, pair))?;
    part("netlink: shared", || shared(&app, pair))?;
    part("netlink: receiving", || receiving(&app, pair))?;
    part("netlink: segments", || segments(&app, pair))
}

fn interfaces() -> Result<Vec<String>> {
    fs::read_dir("/sys/class/net")?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect()
}

/// Require that the programs ran this often since the last look.
fn ran(app: &App, before: &mut [u64; 8], expected: &[(&str, u64)]) -> Result<()> {
    // The other end receives a frame a moment after it was sent.
    thread::sleep(Duration::from_millis(20));
    for (slot, name) in (0..).zip(PROGRAMS) {
        let now = app.notes.count(slot)?;
        let last = &mut before[slot as usize];
        let wanted = expected
            .iter()
            .find(|(wanted, _)| *wanted == name)
            .map_or(0, |(_, count)| *count);
        if now - *last != wanted {
            return Err(format!("{name} ran {} times, not {wanted}", now - *last).into());
        }
        *last = now;
    }
    Ok(())
}

/// How often each program has run.
fn counts(app: &App) -> Result<[u64; 8]> {
    let mut counts = [0; 8];
    for (slot, count) in (0..).zip(&mut counts) {
        *count = app.notes.count(slot)?;
    }
    Ok(counts)
}

fn filter(app: &App, place: Traffic, name: &str) -> Result<TrafficLink> {
    place
        .attach(app.program(name)?)
        .map_err(|error| format!("{name} at {place:?}: {error}").into())
}

fn traffic(app: &App, Pair { here, there, .. }: Pair) -> Result<()> {
    let mut before = counts(app)?;
    let ingress = Traffic::ingress(here);

    // The newest one runs first.
    let stop = filter(app, ingress, "stop")?;
    let through = filter(app, ingress, "through")?;
    assert_eq!(through.priority() + 1, stop.priority());
    send(there)?;
    ran(app, &mut before, &[("through", 1), ("stop", 1)])?;
    assert_eq!(app.notes.value(0)?, IPV4);
    send(here)?;
    ran(app, &mut before, &[])?;

    // After a program that accepts, others do not run.
    drop(through);
    let last = ingress.priority(NonZeroU16::MAX);
    let through = filter(app, last, "through")?;
    assert_eq!(through.priority(), u16::MAX);
    send(there)?;
    ran(app, &mut before, &[("stop", 1)])?;
    stop.detach()?;
    send(there)?;
    ran(app, &mut before, &[("through", 1)])?;

    // Linux chooses only among the upper half of all priorities.
    let fixed = filter(app, ingress.priority(NonZeroU16::MIN), "stop")?;
    let newest = filter(app, ingress, "through")?;
    assert!(newest.priority() >= 1 << 15);
    send(there)?;
    ran(app, &mut before, &[("stop", 1)])?;
    drop((fixed, newest));

    // Two at one priority. Dropping one leaves the other.
    let stop = filter(app, last, "stop")?;
    send(there)?;
    ran(app, &mut before, &[("stop", 1)])?;
    drop(stop);
    send(there)?;
    ran(app, &mut before, &[("through", 1)])?;

    // An action, whose verdict to go on ends the classification.
    let egress = Traffic::egress(here).priority(NonZeroU16::MIN);
    let act = filter(app, egress, "act")?;
    let stop = filter(app, Traffic::egress(here).priority(NonZeroU16::MAX), "stop")?;
    send(here)?;
    ran(app, &mut before, &[("act", 1)])?;
    let taken = egress.attach(app.program("act")?);
    assert!(matches!(
        taken,
        Err(ProgramError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists
    ));
    act.detach()?;
    send(here)?;
    ran(app, &mut before, &[("stop", 1)])?;
    drop(stop);

    // Removal reaches the namespace of the attachment from another one.
    thread::spawn(move || {
        // SAFETY: This changes only the network namespace of this thread.
        let status = unsafe { libc::unshare(libc::CLONE_NEWNET) };
        assert_eq!(status, 0);
        through.detach()
    })
    .join()
    .map_err(|_| "the thread panicked")??;
    send(there)?;
    send(here)?;
    ran(app, &mut before, &[])?;

    let route = ingress.attach(app.program("sent")?);
    assert!(matches!(route, Err(ProgramError::Mismatch)));
    let missing = Traffic::ingress(NonZeroU32::MAX.min(NonZeroU32::new(9999).ok_or("zero")?));
    let missing = missing.attach(app.program("stop")?);
    assert!(matches!(
        missing,
        Err(ProgramError::Io(error)) if error.raw_os_error() == Some(libc::ENODEV)
            || error.to_string().contains("device")
    ));
    writeln!(
        io::stdout(),
        "filters and an action in classic traffic control"
    )?;
    Ok(())
}

/// The start of a request about filters or queueing disciplines.
fn place(interface: NonZeroU32, handle: u32, parent: u32, info: u32) -> Vec<u8> {
    [0, interface.get(), handle, parent, info]
        .map(u32::to_ne_bytes)
        .concat()
}

/// Someone else removes a filter and puts their own in its place.
fn replaced_filter(app: &App, Pair { here, there, .. }: Pair) -> Result<()> {
    const DELETE_FILTER: u16 = 45;
    const INGRESS: u32 = 0xffff_fff2;
    let mut before = counts(app)?;
    let at = Traffic::ingress(here).priority(NonZeroU16::MIN);
    let remove = place(here, 0, INGRESS, 1 << 16);
    for (name, other) in [("through", "stop"), ("act", "stop"), ("act", "act")] {
        let ours = filter(app, at, name)?;
        routing(DELETE_FILTER, 0, &remove)?;
        if name == other {
            // Nothing took its place.
            let gone = ours.detach().map_err(|error| error.kind());
            assert_eq!(gone, Err(io::ErrorKind::NotFound));
            continue;
        }
        let theirs = filter(app, at, other)?;
        let error = ours.detach().err().ok_or("detached a foreign filter")?;
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
        writeln!(io::stdout(), "{name} replaced by {other}: {error}")?;
        send(there)?;
        ran(app, &mut before, &[(other, 1)])?;
        theirs.detach()?;
    }
    send(there)?;
    ran(app, &mut before, &[])
}

/// The older discipline has a place for received packets only.
fn legacy(app: &App, Pair { here, there, .. }: Pair) -> Result<()> {
    const NEW_DISCIPLINE: u16 = 36;
    let mut before = counts(app)?;
    let mut body = place(there, 0xffff_0000, 0xffff_fff1, 0);
    body.extend(attribute(1, b"ingress\0"));
    routing(NEW_DISCIPLINE, NEW, &body)?;
    let egress = Traffic::egress(there).attach(app.program("stop")?);
    assert!(matches!(egress, Err(ProgramError::Choice(_))));
    let link = filter(app, Traffic::ingress(there), "stop")?;
    send(here)?;
    ran(app, &mut before, &[("stop", 1)])?;

    // The traditional way to name this place changes how Linux lists it.
    let mut body = place(there, 0, 0xffff_0000, 5 << 16 | 0x0300);
    body.extend(attribute(1, b"matchall\0"));
    body.extend(attribute(2, &[]));
    routing(44, NEW, &body)?;
    link.detach()?;
    send(here)?;
    ran(app, &mut before, &[])?;
    writeln!(io::stdout(), "the `ingress` discipline takes no egress")?;
    Ok(())
}

/// Number of a request for a new route.
const NEW_ROUTE: u16 = 24;

fn octets(address: IpAddr) -> Vec<u8> {
    match address {
        IpAddr::V4(address) => address.octets().to_vec(),
        IpAddr::V6(address) => address.octets().to_vec(),
    }
}

/// Address family of a netlink message.
fn family(address: IpAddr) -> u8 {
    if address.is_ipv6() { 10 } else { 2 }
}

/// Give an interface an address that is usable at once.
fn address(interface: NonZeroU32, address: IpAddr, prefix: u8) -> Result<()> {
    const NEW_ADDRESS: u16 = 20;
    const NO_CHECK: u8 = 2;
    let mut body = vec![family(address), prefix, NO_CHECK, 0];
    body.extend(interface.get().to_ne_bytes());
    body.extend(attribute(1, &octets(address)));
    body.extend(attribute(2, &octets(address)));
    Ok(routing(NEW_ADDRESS, NEW, &body)?)
}

/// Combinations that a route does not take.
fn refused(app: &App, Pair { here, .. }: Pair) -> Result<()> {
    let program = |name| app.program(name);
    let four = Route::new(Ipv4Addr::new(10, 9, 0, 0), 16, here);
    let six = Route::new(Ipv6Addr::new(0xfd09, 0, 0, 0, 0, 0, 0, 0), 16, here);
    for (route, names) in [
        (four, &[][..]),
        (four, &["sent", "other"]),
        (four, &["segment"]),
        (six, &["segment", "sent"]),
        (six.headroom(1), &["segment"]),
    ] {
        let programs = names.iter().map(|name| program(name));
        let programs = programs.collect::<Result<Vec<_>>>()?;
        let result = route.attach(&programs);
        assert!(matches!(result, Err(ProgramError::Choice(_))), "{names:?}");
    }
    for route in [four.via(NEAR6), six.via(NEAR4)] {
        let result = route.attach(&[program("sent")?]);
        assert!(matches!(result, Err(ProgramError::Choice(_))), "{route:?}");
    }

    // Only Linux knows that no interface leads to these.
    for route in [
        four.via(Ipv4Addr::new(10, 77, 0, 1)),
        six.via(Ipv6Addr::new(0xfd77, 0, 0, 0, 0, 0, 0, 1)),
    ] {
        let result = route.attach(&[program("sent")?]);
        assert!(matches!(result, Err(ProgramError::Io(_))), "{route:?}");
    }
    let result = four.attach(&[program("stop")?]);
    assert!(matches!(result, Err(ProgramError::Mismatch)));
    for route in [
        Route::new(Ipv4Addr::new(10, 9, 0, 1), 16, here),
        Route::new(Ipv4Addr::new(10, 9, 0, 0), 33, here),
        Route::new(Ipv6Addr::LOCALHOST, 127, here),
    ] {
        assert!(route.attach(&[program("sent")?]).is_err(), "{route:?}");
    }
    let result = four.headroom(257).attach(&[program("transmitted")?]);
    assert!(matches!(result, Err(ProgramError::Io(_))));

    // The place of a route of another tool is taken, and that one stays.
    let network = Ipv4Addr::new(10, 9, 0, 0);
    let mut body = vec![2, 16, 0, 0, 254, 4, 253, 1, 0, 0, 0, 0];
    body.extend(attribute(1, &network.octets()));
    body.extend(attribute(4, &here.get().to_ne_bytes()));
    body.extend(attribute(6, &5000u32.to_ne_bytes()));
    routing(NEW_ROUTE, libc::NLM_F_CREATE | libc::NLM_F_EXCL, &body)?;
    let result = four.metric(5000).attach(&[program("sent")?]);
    assert!(matches!(
        result,
        Err(ProgramError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists
    ));
    delete(network.into(), 16)
}

/// Send a datagram to an address, which a program on its route may drop.
fn datagram(to: IpAddr) -> Result<()> {
    let from: IpAddr = match to {
        IpAddr::V4(_) => HERE4.into(),
        IpAddr::V6(_) => HERE6.into(),
    };
    let _ = UdpSocket::bind((from, 0))?.send_to(b"rsl!", (to, 9));
    Ok(())
}

/// Delete a route like another tool, whatever programs it has.
fn delete(destination: IpAddr, prefix: u8) -> Result<()> {
    const DELETE_ROUTE: u16 = 25;
    let mut body = vec![
        family(destination),
        prefix,
        0,
        0,
        254,
        0,
        255,
        0,
        0,
        0,
        0,
        0,
    ];
    body.extend(attribute(1, &octets(destination)));
    routing(DELETE_ROUTE, 0, &body).map_err(|error| format!("deleting a route: {error}").into())
}

/// Another tool adds a second router to our route.
fn shared(app: &App, Pair { here, .. }: Pair) -> Result<()> {
    let mut before = counts(app)?;
    let network = Ipv6Addr::new(0xfd09, 0, 0, 0, 0, 0, 0, 0);
    let target = Ipv6Addr::new(0xfd09, 0, 0, 0, 0, 0, 0, 1);
    let second = Ipv6Addr::new(0xfd05, 0, 0, 0, 0, 0, 0, 3);
    let route = Route::new(network, 16, here).via(NEAR6);
    let link = route.attach(&[app.program("other")?])?;
    let mut body = vec![10, 16, 0, 0, 254, 4, 0, 1, 0, 0, 0, 0];
    body.extend(attribute(1, &network.octets()));
    body.extend(attribute(4, &here.get().to_ne_bytes()));
    body.extend(attribute(5, &second.octets()));
    body.extend(attribute(6, &1024u32.to_ne_bytes()));
    routing(NEW_ROUTE, libc::NLM_F_CREATE | libc::NLM_F_APPEND, &body)?;
    link.detach()?;
    for _ in 0..16 {
        datagram(target.into())?;
    }
    ran(app, &mut before, &[])?;

    // The other router is still there.
    delete(network.into(), 16)?;
    writeln!(io::stdout(), "one of two IPv6 routers")?;
    Ok(())
}

fn sending(app: &App, Pair { here, .. }: Pair) -> Result<()> {
    let mut before = counts(app)?;
    let sent = app.program("sent")?;
    let other = app.program("other")?;
    let transmitted = app.program("transmitted")?;
    let cases: [(IpAddr, IpAddr, IpAddr, u64); 2] = [
        (
            Ipv4Addr::new(10, 9, 0, 0).into(),
            Ipv4Addr::new(10, 9, 0, 1).into(),
            NEAR4.into(),
            IPV4,
        ),
        (
            Ipv6Addr::new(0xfd09, 0, 0, 0, 0, 0, 0, 0).into(),
            Ipv6Addr::new(0xfd09, 0, 0, 0, 0, 0, 0, 1).into(),
            NEAR6.into(),
            IPV6,
        ),
    ];
    for (network, target, router, protocol) in cases {
        let route = Route::new(network, 16, here);
        let link = route.headroom(20).attach(&[transmitted, sent])?;
        datagram(target)?;
        ran(app, &mut before, &[("sent", 1), ("transmitted", 1)])?;
        assert_eq!(app.notes.value(4)?, protocol);
        assert_eq!(app.notes.value(6)?, protocol);
        let twice = route.attach(&[other]).err();
        assert!(matches!(
            twice,
            Some(ProgramError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists
        ));

        // The lowest metric wins. These two differ only in it.
        let high = route.metric(5000).attach(&[other])?;
        datagram(target)?;
        ran(app, &mut before, &[("sent", 1), ("transmitted", 1)])?;
        link.detach()?;
        datagram(target)?;
        ran(app, &mut before, &[("other", 1)])?;
        let low = route.metric(2000).via(router).attach(&[other])?;
        high.detach()?;
        datagram(target)?;
        ran(app, &mut before, &[("other", 1)])?;
        drop(low);
        datagram(target)?;
        ran(app, &mut before, &[])?;

        // Another tool replaces the route.
        let ours = route.attach(&[sent])?;
        delete(network, 16)?;
        let theirs = route.attach(&[other])?;
        let error = ours.detach().err().ok_or("deleted a foreign route")?;
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
        datagram(target)?;
        ran(app, &mut before, &[("other", 1)])?;
        theirs.detach()?;

        // Another tool deletes it. A route of the same program with another
        // metric stays.
        let ours = route.attach(&[sent])?;
        delete(network, 16)?;
        let theirs = route.metric(5000).attach(&[sent])?;
        let gone = ours.detach().map_err(|error| error.kind());
        assert_eq!(gone, Err(io::ErrorKind::NotFound));
        datagram(target)?;
        ran(app, &mut before, &[("sent", 1)])?;
        theirs.detach()?;

        // The route to everywhere, for an address without another route.
        let everywhere = match network {
            IpAddr::V4(_) => Route::new(Ipv4Addr::UNSPECIFIED, 0, here),
            IpAddr::V6(_) => Route::new(Ipv6Addr::UNSPECIFIED, 0, here),
        };
        let link = everywhere.attach(&[other])?;
        datagram(target)?;
        ran(app, &mut before, &[("other", 1)])?;
        link.detach()?;
        datagram(target)?;
        ran(app, &mut before, &[])?;
    }
    writeln!(io::stdout(), "programs on IPv4 and IPv6 routes")?;
    Ok(())
}

/// Let the other end of the pair send a packet to our interface.
pub(super) fn inject(pair: Pair, protocol: u64, packet: &[u8]) -> Result<()> {
    let mut hardware = [0; 8];
    let text = fs::read_to_string(format!("/sys/class/net/{}/address", pair.name))?;
    for (byte, digits) in hardware.iter_mut().zip(text.trim().split(':')) {
        *byte = u8::from_str_radix(digits, 16)?;
    }
    let protocol = u16::try_from(protocol)?.to_be();
    let mut frame = hardware[..6].to_vec();
    frame.extend([2, 0, 0, 0, 0, 1]);
    frame.extend(protocol.to_ne_bytes());
    frame.extend(packet);

    // SAFETY: The address and the frame are live for the call and their
    // sizes match.
    unsafe {
        let socket = check(libc::socket(libc::AF_PACKET, libc::SOCK_RAW, 0))?;
        let mut address: libc::sockaddr_ll = std::mem::zeroed();
        address.sll_family = libc::sa_family_t::try_from(libc::AF_PACKET)?;
        address.sll_protocol = protocol;
        address.sll_ifindex = i32::try_from(pair.there.get())?;
        address.sll_halen = 6;
        let sent = libc::sendto(
            socket.as_raw_fd(),
            frame.as_ptr().cast(),
            frame.len(),
            0,
            (&raw const address).cast(),
            libc::socklen_t::try_from(size_of_val(&address))?,
        );
        if sent < 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}

/// A packet that takes the route on its way through this host.
fn receiving(app: &App, pair: Pair) -> Result<()> {
    let mut before = counts(app)?;
    let target = Ipv4Addr::new(10, 8, 0, 1);
    let mut packet = [0u8; 28];
    packet[..12].copy_from_slice(&[0x45, 0, 0, 28, 0, 0, 0, 0, 64, 17, 0, 0]);
    packet[12..16].copy_from_slice(&NEAR4.octets());
    packet[16..20].copy_from_slice(&target.octets());
    let sum: u32 = (0..10)
        .map(|at| u32::from(packet[at * 2]) << 8 | u32::from(packet[at * 2 + 1]))
        .sum();
    let sum = !u16::try_from((sum & 0xffff) + (sum >> 16))?;
    packet[10..12].copy_from_slice(&sum.to_be_bytes());
    packet[20..28].copy_from_slice(&[0, 9, 0, 9, 0, 8, 0, 0]);
    let route = Route::new(target, 32, pair.here);
    let link = route.attach(&[app.program("received")?])?;
    inject(pair, IPV4, &packet)?;
    ran(app, &mut before, &[("received", 1)])?;
    assert_eq!(app.notes.value(3)?, IPV4);
    link.detach()?;
    inject(pair, IPV4, &packet)?;
    ran(app, &mut before, &[])?;
    writeln!(io::stdout(), "a program for received packets of a route")?;
    Ok(())
}

/// An IPv6 packet from `source` that visits `segment` and then `next`, with an
/// empty UDP datagram.
pub(super) fn listed(source: Ipv6Addr, segment: Ipv6Addr, next: Ipv6Addr) -> Vec<u8> {
    // The routing header has two segments, one of them left.
    let mut packet = vec![0x60, 0, 0, 0, 0, 48, 43, 64];
    packet.extend(source.octets());
    packet.extend(segment.octets());
    packet.extend([17, 4, 4, 1, 1, 0, 0, 0]);
    packet.extend(next.octets());
    packet.extend(segment.octets());
    packet.extend([0, 9, 0, 9, 0, 8, 0, 0]);
    packet
}

/// Where the program for a segment is.
const SEGMENT: Ipv6Addr = Ipv6Addr::new(0xfd07, 0, 0, 0, 0, 0, 0, 1);

/// Run a program for each packet that names a segment.
pub(super) fn segment(pair: Pair, program: &ProgramFd) -> Result<RouteLink> {
    Ok(Route::new(SEGMENT, 128, pair.here).attach(&[program])?)
}

/// Receive one packet that names the segment.
pub(super) fn to_segment(pair: Pair) -> Result<()> {
    let next = Ipv6Addr::new(0xfd08, 0, 0, 0, 0, 0, 0, 1);
    inject(pair, IPV6, &listed(NEAR6, SEGMENT, next))
}

/// A packet with a list of segments, one of which is a program.
fn segments(app: &App, pair: Pair) -> Result<()> {
    let mut before = counts(app)?;
    let link = segment(pair, app.program("segment")?)?;
    to_segment(pair)?;
    ran(app, &mut before, &[("segment", 1)])?;
    assert_eq!(app.notes.value(7)?, IPV6);
    link.detach()?;
    to_segment(pair)?;
    ran(app, &mut before, &[])?;
    writeln!(io::stdout(), "a program as an IPv6 segment")?;
    Ok(())
}
