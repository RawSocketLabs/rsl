//! Install every kind of packet and socket program that `packets.rs` does
//! not cover, one at a time, and check what each decides.

use std::ffi::CStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::num::NonZeroU32;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::Object;
use rsl_ebpf::program::{
    Anchor, AttachOptions, Hook, Netfilter, Position, ProgramFd, Protocol, Stage, XdpMode,
};

use super::functions::Notes;
use super::packets::{enable, synthetic};
use super::{Result, part, present};

const LOCAL: SocketAddr = SocketAddr::V4(std::net::SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));

/// An application with its notes.
struct App {
    object: Object,
    notes: Notes,
}

impl App {
    /// Check the number of calls so far and the last noted value.
    fn noted(&self, slot: u32, calls: u64, value: u64) -> Result<()> {
        let seen = (self.notes.count(slot)?, self.notes.value(slot).ok());
        if seen != (calls, Some(value)) {
            return Err(format!("slot {slot}: {seen:?}, expected {calls} and {value}").into());
        }
        Ok(())
    }

    fn load(&mut self, name: &str) -> Result<&ProgramFd> {
        let program = self.object.program_mut(name).ok_or("missing program")?;
        program
            .load()
            .map_err(|error| format!("loading {name}: {error}"))?;
        Ok(program.fd()?)
    }
}

pub(super) fn check(status: libc::c_int) -> io::Result<OwnedFd> {
    if status < 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: The caller passes the new descriptor of a successful call.
    Ok(unsafe { OwnedFd::from_raw_fd(status) })
}

pub(super) fn run() -> Result<()> {
    let loopback = enable(c"lo")?;
    let bytes = fs::read("/network.o")?;
    let mut object = Image::parse(&bytes)?.bind(&Globals::default())?.load()?;
    let notes = Notes::take(&mut object)?;
    let mut app = App { object, notes };
    part("network: results", || results(&mut app))?;
    part("network: filter", || filter(&mut app))?;
    part("network: lookup", || lookup(&mut app))?;
    part("network: dissect", || dissect(&mut app, loopback))?;
    part("network: reuseport", || reuseport(&mut app))?;
    part("network: migration", || migration(&mut app))?;
    part("network: streams", || streams(&mut app))?;
    part("network: chain", || chain(&mut app, loopback))?;
    part("network: netkit", || netkit(&mut app))?;
    part("network: veth", || veth(&mut app))
}

/// Programs that a test run proves. `netlink.rs` attaches those for traffic
/// control and routes. The entries of a device or CPU map attach over the map.
fn results(app: &mut App) -> Result<()> {
    let frame = synthetic();
    for (name, slot, value, verdict) in [
        ("classify", 11, 0x0800, 2),
        ("act", 12, 0x0800, 3),
        ("route_in", 13, 0x0800, 0),
        ("route_out", 14, 0x0800, 2),
        ("route_transmit", 15, 0x0800, 128),
        ("reflect", 17, 2, 3),
        ("edit", 18, 5, 0),
        ("seek", 23, u64::from_be_bytes(*b"rvable p"), u32::MAX),
    ] {
        let mut frame = frame;
        frame[6] = 2;
        let mut output = [0; 128];
        let run = app
            .load(name)?
            .test_run(&frame, &mut output)
            .map_err(|error| format!("running {name}: {error}"))?;
        assert_eq!(run.return_value, verdict, "{name}");
        match name {
            "reflect" => {
                assert_eq!(run.data[..6], frame[6..12]);
                assert_eq!(run.data[6..12], frame[..6]);
                assert_eq!(run.data[12..], frame[12..]);
            }
            "edit" => assert_eq!(run.data[6..12], [1, 2, 3, 4, 5, 6]),
            _ => {}
        }
        app.noted(slot, 1, value)?;
        writeln!(io::stdout(), "{name} return={verdict}")?;
    }
    for name in ["departing", "moved", "segment"] {
        app.load(name)?;
        writeln!(io::stdout(), "{name} verified, not run")?;
    }
    Ok(())
}

/// Does a datagram to `receiver` arrive?
fn arrives(receiver: &UdpSocket) -> Result<bool> {
    receiver.set_read_timeout(Some(Duration::from_millis(20)))?;
    UdpSocket::bind(LOCAL)?.send_to(b"rsl!", receiver.local_addr()?)?;
    match receiver.recv(&mut [0; 8]) {
        Ok(4) => Ok(true),
        Ok(bytes) => Err(format!("received {bytes} bytes").into()),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn filter(app: &mut App) -> Result<()> {
    let receiver = UdpSocket::bind(LOCAL)?;

    // Without a hook the kernel pretends that a local socket sends the packet.
    let place = Netfilter::new(Protocol::Ipv4, Stage::LocalOut);
    let program = app.object.program_mut("filter").ok_or("missing filter")?;
    Hook::Netfilter(place).load(program)?;
    let run = program
        .fd()?
        .test_run(&synthetic()[14..], &mut [0; 128])?
        .return_value;
    assert_eq!(run, 0);
    rsl_ebpf::program::unload(program)?;
    app.noted(0, 1, 0)?;
    for place in [
        Netfilter::new(Protocol::Ipv4, Stage::LocalIn),
        Netfilter::new(Protocol::Ipv4, Stage::PreRouting)
            .priority(10)
            .defragment(),
    ] {
        let before = app.notes.count(0)?;
        let link = Hook::Netfilter(place)
            .install(&mut app.object, "filter")
            .map_err(|error| format!("installing {place:?}: {error}"))?;
        assert!(!arrives(&receiver)?);
        app.noted(0, before + 1, 0)?;
        drop(link);
        app.object
            .program_mut("filter")
            .map(rsl_ebpf::program::unload)
            .transpose()?;
        assert!(arrives(&receiver)?);
        app.noted(0, before + 1, 0)?;
    }
    writeln!(io::stdout(), "netfilter dropped a datagram at two stages")?;
    Ok(())
}

fn lookup(app: &mut App) -> Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 4000))?;
    let address = listener.local_addr()?;
    let namespace = File::open("/proc/self/ns/net")?;
    let link = Hook::Namespace(namespace.as_fd()).install(&mut app.object, "lookup")?;
    let refused = TcpStream::connect(address).map_err(|error| error.kind());
    assert_eq!(refused.err(), Some(io::ErrorKind::ConnectionRefused));
    app.noted(1, 1, 6)?;
    drop(link);
    TcpStream::connect(address)?;
    app.noted(1, 1, 6)?;
    writeln!(io::stdout(), "sk_lookup refused a connection")?;
    Ok(())
}

fn dissect(app: &mut App, loopback: NonZeroU32) -> Result<()> {
    let namespace = File::open("/proc/self/ns/net")?;
    let hook = Hook::Namespace(namespace.as_fd());
    let link = hook.install(&mut app.object, "dissect")?;
    let program = app.object.program("dissect").ok_or("missing dissect")?;
    let mut output = [0; 128];
    let run = program.fd()?.test_run(&synthetic(), &mut output)?;
    assert_eq!(run.return_value, 0);

    // struct bpf_flow_keys: offsets, types, ports and addresses.
    assert_eq!(run.data.len(), 56);
    assert_eq!(run.data[2..4], 34u16.to_ne_bytes());
    assert_eq!(run.data[9], 17);
    assert_eq!(run.data[12..16], [0, 1, 0, 2]);
    assert_eq!(run.data[16..24], [192, 0, 2, 1, 192, 0, 2, 2]);
    assert_eq!(run.data[52..56], [0, 1, 0x23, 0x45]);
    app.noted(2, 1, 14)?;

    // The kernel dissects every frame from a packet socket.
    send(loopback)?;
    let calls = app.notes.count(2)?;
    assert!(calls > 1);
    drop(link);
    send(loopback)?;
    assert_eq!(app.notes.count(2)?, calls);
    writeln!(io::stdout(), "flow dissector described a packet")?;
    Ok(())
}

/// A UDP socket that shares its port.
pub(super) fn shared(port: u16) -> Result<UdpSocket> {
    Ok(bound(libc::SOCK_DGRAM, port)?.into())
}

/// A TCP listener that shares its port.
fn listener(port: u16) -> Result<TcpListener> {
    let socket = bound(libc::SOCK_STREAM, port)?;

    // SAFETY: The descriptor is a live socket.
    if unsafe { libc::listen(socket.as_raw_fd(), 8) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(socket.into())
}

/// A socket of `kind` on the loopback address that shares its port.
fn bound(kind: libc::c_int, port: u16) -> Result<OwnedFd> {
    // SAFETY: These calls take no pointers other than the live option and
    // address values, whose sizes match.
    unsafe {
        let socket = check(libc::socket(libc::AF_INET, kind, 0))?;
        let on = 1i32;
        let status = libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_REUSEPORT,
            (&raw const on).cast(),
            4,
        );
        if status != 0 {
            return Err(io::Error::last_os_error().into());
        }
        let mut address: libc::sockaddr_in = std::mem::zeroed();
        address.sin_family = libc::sa_family_t::try_from(libc::AF_INET)?;
        address.sin_port = port.to_be();
        address.sin_addr.s_addr = u32::from(Ipv4Addr::LOCALHOST).to_be();
        let size = libc::socklen_t::try_from(size_of_val(&address))?;
        if libc::bind(socket.as_raw_fd(), (&raw const address).cast(), size) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(socket)
    }
}

fn reuseport(app: &mut App) -> Result<()> {
    let one = shared(4100)?;
    let two = shared(4100)?;
    for name in ["choose", "migrate"] {
        app.load(name)?.attach_socket(one.as_fd())?;
    }

    // The second program replaced the first and leaves the choice alone.
    let sender = UdpSocket::bind(LOCAL)?;
    let received = || -> Result<usize> {
        sender.send_to(b"rsl!", one.local_addr()?)?;
        let mut count = 0;
        for socket in [&one, &two] {
            socket.set_read_timeout(Some(Duration::from_millis(20)))?;
            count += usize::from(socket.recv(&mut [0; 8]).is_ok());
        }
        Ok(count)
    };
    assert_eq!(received()?, 1);
    app.noted(4, 1, 0)?;
    let program = app.object.program("choose").ok_or("missing choose")?;
    program.fd()?.attach_socket(one.as_fd())?;
    assert_eq!(received()?, 0);
    app.noted(3, 1, 4100)?;
    app.noted(4, 1, 0)?;
    writeln!(io::stdout(), "sk_reuseport dropped for a group of sockets")?;
    Ok(())
}

/// Close a listener with a connection that nobody accepted. Linux asks the
/// program, and another listener of the group gets the connection.
fn migration(app: &mut App) -> Result<()> {
    let mut group = vec![listener(4101)?, listener(4101)?];
    let program = app.object.program("migrate").ok_or("missing migrate")?;
    program.fd()?.attach_socket(group[0].as_fd())?;
    let before = app.notes.count(4)?;
    let mut client = TcpStream::connect(group[0].local_addr()?)?;
    app.noted(4, before + 1, 0)?;

    let holder = waiting(&group)?.ok_or("no listener has the connection")?;
    drop(group.remove(holder));
    app.noted(4, before + 2, u64::from(client.local_addr()?.port()))?;
    assert_eq!(waiting(&group)?, Some(0));

    let (mut server, peer) = group[0].accept()?;
    assert_eq!(peer, client.local_addr()?);
    client.write_all(b"moved")?;
    let mut data = [0; 5];
    server.read_exact(&mut data)?;
    assert_eq!(&data, b"moved");
    writeln!(io::stdout(), "sk_reuseport/migrate saw a connection move")?;
    Ok(())
}

/// The first listener with a connection to accept, within a second.
fn waiting(group: &[TcpListener]) -> Result<Option<usize>> {
    let mut polled: Vec<_> = group
        .iter()
        .map(|listener| libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();

    // SAFETY: The pointer and length describe the live entries.
    let ready = unsafe { libc::poll(polled.as_mut_ptr(), polled.len().try_into()?, 1000) };
    if ready < 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(polled.iter().position(|entry| entry.revents != 0))
}

/// Make a socket map with one entry, by hand.
pub(super) fn socket_map() -> Result<OwnedFd> {
    const SOCKMAP: u32 = 15;
    let attributes = [SOCKMAP, 4, 4, 1, 0];

    // SAFETY: BPF_MAP_CREATE reads this initialized prefix of bpf_attr.
    let status = unsafe {
        libc::syscall(
            libc::SYS_bpf,
            0,
            attributes.as_ptr(),
            size_of_val(&attributes),
        )
    };
    Ok(check(libc::c_int::try_from(status)?)?)
}

pub(super) fn insert(map: &OwnedFd, socket: &TcpStream) -> Result<()> {
    #[repr(C)]
    struct Update {
        map: u32,
        padding: u32,
        key: u64,
        value: u64,
        flags: u64,
    }

    let key = 0u32;
    let value = socket.as_raw_fd();
    let update = Update {
        map: u32::try_from(map.as_raw_fd())?,
        padding: 0,
        key: (&raw const key).addr().try_into()?,
        value: (&raw const value).addr().try_into()?,
        flags: 0,
    };

    // SAFETY: BPF_MAP_UPDATE_ELEM reads this layout, and both pointers lead
    // to live words of the sizes that the map was made with.
    let status = unsafe { libc::syscall(libc::SYS_bpf, 2, &raw const update, size_of::<Update>()) };
    if status != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

pub(super) fn connection() -> Result<(TcpStream, TcpStream)> {
    let listener = TcpListener::bind(LOCAL)?;
    let client = TcpStream::connect(listener.local_addr()?)?;
    let (server, _) = listener.accept()?;
    server.set_read_timeout(Some(Duration::from_millis(100)))?;
    Ok((client, server))
}

fn streams(app: &mut App) -> Result<()> {
    // What a socket sends.
    let map = socket_map()?;
    let hook = Hook::SocketMap(map.as_fd());
    let link = hook.install(&mut app.object, "message")?;
    let (mut client, _server) = connection()?;
    insert(&map, &client)?;
    client.write_all(b"hi")?;
    app.noted(5, 1, 2)?;
    drop(link);

    // The socket keeps the program that it found in the map.
    let refused = client.write(b"hello").map_err(|error| error.raw_os_error());
    assert_eq!(refused.err(), Some(Some(libc::EACCES)));
    app.noted(5, 2, 5)?;

    // Linux 7.3.11 asks the program again after a refusal. Linux 7.3.8
    // refuses everything that the socket sends from then on.
    let (runs, size) = match client.write(b"hi") {
        Ok(_) => (3, 2),
        Err(error) => {
            assert_eq!(error.raw_os_error(), Some(libc::EACCES));
            (2, 5)
        }
    };
    app.noted(5, runs, size)?;

    // Without the program, the map changes nothing for a new socket.
    let (mut client, mut server) = connection()?;
    insert(&map, &client)?;
    client.write_all(b"hello")?;
    server.read_exact(&mut [0; 5])?;
    app.noted(5, runs, size)?;

    // What a socket receives, packet by packet.
    let map = socket_map()?;
    let hook = Hook::SocketMap(map.as_fd());
    let link = hook.install(&mut app.object, "data")?;
    let (mut client, mut server) = connection()?;
    insert(&map, &server)?;
    client.write_all(b"hello")?;
    assert!(server.read(&mut [0; 5]).is_err());
    app.noted(6, 1, 5)?;
    drop((link, map));

    // What a socket receives, message by message.
    let map = socket_map()?;
    let hook = Hook::SocketMap(map.as_fd());
    let parser = hook.install(&mut app.object, "parse")?;
    let verdict = hook.install(&mut app.object, "parsed")?;
    let (mut client, mut server) = connection()?;
    insert(&map, &server)?;
    client.write_all(b"onetwo33")?;
    let mut received = [0; 8];
    server.read_exact(&mut received)?;
    assert_eq!(&received, b"onetwo33");

    // Two messages, and each run sees the length of all received bytes.
    app.noted(8, 2, 8)?;
    assert!(app.notes.count(7)? >= 2);
    drop((parser, verdict, map));
    writeln!(io::stdout(), "socket map programs judged three streams")?;
    Ok(())
}

/// Send the test frame out of an interface.
pub(super) fn send(index: NonZeroU32) -> Result<()> {
    let frame = synthetic();

    // SAFETY: The address and the frame are live for the call and their
    // sizes match.
    unsafe {
        let socket = check(libc::socket(libc::AF_PACKET, libc::SOCK_RAW, 0))?;
        let mut address: libc::sockaddr_ll = std::mem::zeroed();
        address.sll_family = libc::sa_family_t::try_from(libc::AF_PACKET)?;
        address.sll_protocol = 0x0800u16.to_be();
        address.sll_ifindex = i32::try_from(index.get())?;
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

fn chain(app: &mut App, loopback: NonZeroU32) -> Result<()> {
    let hook = Hook::Tcx(loopback);
    let last = |app: &App| -> Result<u64> {
        assert!(arrives(&UdpSocket::bind(LOCAL)?)?);
        app.notes.value(20)
    };
    for name in ["first", "second", "last"] {
        hook.load(app.object.program_mut(name).ok_or("missing program")?)?;
    }
    let program = |name| app.object.program(name).ok_or("missing program");
    let first = hook.attach(program("first")?)?;
    for (position, expected) in [
        (Position::Last, 2),
        (Position::First, 1),
        (Position::Before(Anchor::Link(&first)), 1),
        (Position::After(Anchor::Program(program("first")?.fd()?)), 2),
    ] {
        let options = AttachOptions::new().position(position);
        let _second = hook.attach_with(program("second")?, &options)?;
        assert_eq!(last(app)?, expected, "{position:?}");
    }

    // A program that accepts hides the rest of the chain.
    let options = AttachOptions::new().position(Position::First);
    let accept = hook.attach_with(program("last")?, &options)?;
    assert_eq!(last(app)?, 3);
    accept.update(program("second")?)?;
    assert_eq!(last(app)?, 1);
    accept.detach()?;
    first.detach()?;
    let calls = app.notes.count(20)?;
    last(app)?;
    assert_eq!(app.notes.count(20)?, calls);
    writeln!(io::stdout(), "TCX chain order, update and detach")?;
    Ok(())
}

/// Add an interface of a kind that needs no settings. A pair gets a name
/// for its other end from the kernel.
pub(super) fn create(kind: &str, name: &CStr) -> io::Result<()> {
    const NEW_LINK: u16 = 16;
    const NAME: u16 = 3;
    const LINK_INFO: u16 = 18;
    const INFO_KIND: u16 = 1;

    // An empty struct ifinfomsg follows the message header.
    let mut body = vec![0; 16];
    body.extend(attribute(NAME, name.to_bytes_with_nul()));
    body.extend(attribute(LINK_INFO, &attribute(INFO_KIND, kind.as_bytes())));
    routing(NEW_LINK, NEW, &body)
}

/// Bring up both ends of a pair, and return their indexes once they can send.
///
/// Until Linux has noticed the connection, a new device drops every packet
/// and reports success.
pub(super) fn enable_pair(names: [&CStr; 2]) -> Result<[NonZeroU32; 2]> {
    let ends = [enable(names[0])?, enable(names[1])?];
    for name in names {
        let state = format!("/sys/class/net/{}/operstate", name.to_str()?);
        let end = Instant::now() + Duration::from_secs(5);
        while fs::read_to_string(&state)?.trim() != "up" {
            if Instant::now() > end {
                return Err(format!("{name:?} does not come up").into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }

        // The state changes just before the queue does, under the lock that
        // this call takes.
        enable(name)?;
    }
    Ok(ends)
}

/// Flags of a request for something that must not exist yet.
pub(super) const NEW: i32 = libc::NLM_F_CREATE | libc::NLM_F_EXCL;

/// An attribute of a netlink message.
pub(super) fn attribute(id: u16, value: &[u8]) -> Vec<u8> {
    let size = u16::try_from(value.len() + 4).expect("short attribute");
    let mut bytes = [size.to_ne_bytes(), id.to_ne_bytes()].concat();
    bytes.extend(value);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    bytes
}

/// Send one request to the kernel's routing socket and wait for its answer.
pub(super) fn routing(kind: u16, flags: i32, body: &[u8]) -> io::Result<()> {
    ask(libc::NETLINK_ROUTE, kind, flags, body)
}

/// Send one request to a part of the kernel and wait for its answer.
pub(super) fn ask(part: i32, kind: u16, flags: i32, body: &[u8]) -> io::Result<()> {
    exchange(part, &message(kind, libc::NLM_F_ACK | flags, body))
}

/// A netlink message, which fills a multiple of four bytes.
pub(super) fn message(kind: u16, flags: i32, body: &[u8]) -> Vec<u8> {
    let flags = libc::NLM_F_REQUEST | flags;
    let mut message = u32::try_from(body.len() + 16)
        .expect("short message")
        .to_ne_bytes()
        .to_vec();
    message.extend(kind.to_ne_bytes());
    message.extend(u16::try_from(flags).expect("low bits").to_ne_bytes());
    message.extend([0; 8]);
    message.extend(body);
    message.resize(message.len().next_multiple_of(4), 0);
    message
}

/// Send messages to a part of the kernel and wait for the first answer.
pub(super) fn exchange(part: i32, message: &[u8]) -> io::Result<()> {
    let mut reply = [0u8; 1024];

    // SAFETY: Both buffers are live and their exact sizes are passed.
    let received = unsafe {
        let socket = check(libc::socket(libc::AF_NETLINK, libc::SOCK_RAW, part))?;
        let fd = socket.as_raw_fd();
        if libc::send(fd, message.as_ptr().cast(), message.len(), 0) < 0 {
            return Err(io::Error::last_os_error());
        }
        libc::recv(fd, reply.as_mut_ptr().cast(), reply.len(), 0)
    };
    if received < 20 {
        return Err(io::Error::last_os_error());
    }

    // The answer is a struct nlmsgerr, a header and a negative error.
    let error = i32::from_ne_bytes(reply[16..20].try_into().expect("four bytes"));
    if error == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(-error))
    }
}

/// The primary end of a netkit device and its peer. Tests share the device.
pub(super) fn netkit_pair() -> Result<[NonZeroU32; 2]> {
    match create("netkit", c"rslkit") {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
            Err(format!("creating netkit: {error}").into())
        }
        _ => enable_pair([c"rslkit", c"nk0"]),
    }
}

fn netkit(app: &mut App) -> Result<()> {
    let [primary, peer] = netkit_pair()?;
    let hook = Hook::Netkit(primary);
    let links = [
        hook.install(&mut app.object, "primary")?,
        hook.install(&mut app.object, "peer")?,
    ];
    let sent = |name: &str| -> Result<u64> {
        let path = format!("/sys/class/net/{name}/statistics/rx_packets");
        Ok(fs::read_to_string(path)?.trim().parse()?)
    };
    let (kit, other) = (sent("rslkit")?, sent("nk0")?);
    assert!(send(primary).is_err());
    app.noted(9, 1, 0)?;
    assert_eq!(sent("nk0")?, other, "the primary end drops");
    send(peer)?;
    app.noted(10, 1, 0)?;
    assert!(sent("rslkit")? > kit);
    drop(links);
    send(primary)?;
    assert!(sent("nk0")? > other);
    app.noted(9, 1, 0)?;
    writeln!(io::stdout(), "netkit programs at both ends")?;
    Ok(())
}

/// A program bound to one device, which can use its hardware hints.
fn veth(app: &mut App) -> Result<()> {
    if !present("veth")? {
        writeln!(io::stdout(), "not tested without veth: device-bound XDP")?;
        return Ok(());
    }
    create("veth", c"rslveth").map_err(|error| format!("creating veth: {error}"))?;
    let [here, there] = enable_pair([c"rslveth", c"veth0"])?;
    let link = Hook::Xdp(here, XdpMode::DriverBound).install(&mut app.object, "bound")?;
    send(there)?;
    std::thread::sleep(Duration::from_millis(20));
    app.noted(19, 1, 0)?;
    drop(link);
    send(there)?;
    std::thread::sleep(Duration::from_millis(20));
    app.noted(19, 1, 0)?;
    writeln!(io::stdout(), "device-bound XDP on veth")?;
    Ok(())
}
