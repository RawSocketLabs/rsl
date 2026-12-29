//! Run programs in the drivers of real network cards. QEMU emulates the
//! cards, and connects them to each other and to nothing else.

use std::ffi::CString;
use std::fs;
use std::io::{self, Write};
use std::num::NonZeroU32;
use std::os::fd::{AsRawFd, OwnedFd};
use std::time::Duration;

use rsl_ebpf::loader::{Descriptors, DeviceMap, Update, take};
use rsl_ebpf::program::{Hook, ProgramFd, XdpMode};

use super::helpers::App;
use super::maps::Receiver;
use super::netlink::modules;
use super::network::{check, enable_pair};
use super::packets::request;
use super::structures::wait;
use super::{Result, SMALL, page_size, present};

/// Type of the test's frames.
const EXPERIMENT: u16 = 0x88b5;

/// Bytes in a frame of the test.
const SIZE: usize = 64;

/// What `obey` does with a frame.
mod order {
    pub(super) const PASS: u8 = 0;
    pub(super) const DROP: u8 = 1;
    pub(super) const TRANSMIT: u8 = 2;
    pub(super) const REDIRECT: u8 = 3;
    pub(super) const SOCKET: u8 = 4;
}

/// A network card with a socket that sees the test's frames.
struct Card {
    driver: &'static str,
    name: CString,
    index: NonZeroU32,
    address: [u8; 6],
    socket: OwnedFd,
}

pub(super) fn run() -> Result<()> {
    let mut drivers = vec!["igb", "virtio_net", "e1000e"];
    if !modules(&drivers, "programs in drivers of network cards")? {
        return Ok(());
    }
    if SMALL && interface(drivers[0]).is_err() {
        // The guest gets the cards for modules, and this kernel has none.
        writeln!(io::stdout(), "not tested without the cards: their drivers")?;
        return Ok(());
    }

    // Fedora does not build this one for riscv64, and Linux has none for
    // pages of 64 KiB.
    if cfg!(any(target_arch = "riscv64", target_arch = "powerpc64")) && !present("vmxnet3")? {
        writeln!(io::stdout(), "not tested without vmxnet3: its programs")?;
    } else {
        drivers.insert(1, "vmxnet3");
    }
    let names = drivers
        .iter()
        .map(|driver| interface(driver))
        .collect::<Result<Vec<_>>>()?;
    for pair in names.windows(2) {
        enable_pair([&pair[0], &pair[1]])?;
    }
    let mut cards = Vec::new();
    for (driver, name) in drivers.into_iter().zip(names) {
        cards.push(Card::open(driver, name)?);
    }
    let sender = cards.pop().ok_or("missing the sender")?;
    for (position, card) in cards.iter().enumerate() {
        obeys(card, &cards[(position + 1) % cards.len()], &sender)?;
    }
    let last = cards.last().ok_or("missing the receiver")?;
    whole(last, &sender)
}

/// Name of the interface that a driver runs. The device below may be on
/// another bus than the card.
fn interface(driver: &str) -> Result<CString> {
    for entry in fs::read_dir("/sys/class/net")? {
        let path = entry?.path();
        let Ok(found) = fs::read_link(path.join("device/driver")) else {
            continue;
        };
        if found.file_name().is_some_and(|name| name == driver) {
            let name = path.file_name().and_then(|name| name.to_str());
            return Ok(CString::new(name.ok_or("strange name")?)?);
        }
    }
    Err(format!("no card uses {driver}").into())
}

impl Card {
    fn open(driver: &'static str, name: CString) -> Result<Self> {
        // SAFETY: The name ends with a zero.
        let index = NonZeroU32::new(unsafe { libc::if_nametoindex(name.as_ptr()) })
            .ok_or_else(io::Error::last_os_error)?;
        let text = fs::read_to_string(format!("/sys/class/net/{}/address", name.to_str()?))?;
        let mut address = [0; 6];
        for (byte, digits) in address.iter_mut().zip(text.trim().split(':')) {
            *byte = u8::from_str_radix(digits, 16)?;
        }

        // SAFETY: The address and the time are live for the calls, and their
        // sizes match.
        let socket = unsafe {
            let kind = i32::from(EXPERIMENT.to_be());
            let socket = check(libc::socket(libc::AF_PACKET, libc::SOCK_RAW, kind))?;
            let mut place: libc::sockaddr_ll = std::mem::zeroed();
            place.sll_family = libc::sa_family_t::try_from(libc::AF_PACKET)?;
            place.sll_protocol = EXPERIMENT.to_be();
            place.sll_ifindex = i32::try_from(index.get())?;
            let size = libc::socklen_t::try_from(size_of_val(&place))?;
            if libc::bind(socket.as_raw_fd(), (&raw const place).cast(), size) != 0 {
                return Err(io::Error::last_os_error().into());
            }
            socket
        };
        Ok(Self {
            driver,
            name,
            index,
            address,
            socket,
        })
    }

    /// A frame from this card to another one.
    fn frame(&self, to: &Card, order: u8, size: usize) -> Vec<u8> {
        let mut frame = [to.address, self.address].concat();
        frame.extend(EXPERIMENT.to_be_bytes());
        frame.push(order);
        frame.resize(size - 1, 0x5a);
        frame.push(0xa5);
        frame
    }

    fn send(&self, frame: &[u8]) -> Result<()> {
        // SAFETY: The frame is live, and its exact size is passed.
        let sent = unsafe {
            let fd = self.socket.as_raw_fd();
            libc::send(fd, frame.as_ptr().cast(), frame.len(), 0)
        };
        if sent < 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }

    /// The next frame that the card received and no program kept.
    fn next(&self) -> io::Result<Option<Vec<u8>>> {
        let mut buffer = [0; 2048];

        // SAFETY: The buffer is live, and its exact size is passed.
        let size = unsafe {
            let fd = self.socket.as_raw_fd();
            let size = buffer.len();
            libc::recv(fd, buffer.as_mut_ptr().cast(), size, libc::MSG_DONTWAIT)
        };
        match usize::try_from(size) {
            Ok(size) => Ok(Some(buffer[..size].to_vec())),
            Err(_) => match io::Error::last_os_error() {
                error if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
                error => Err(error),
            },
        }
    }

    /// Wait for a frame.
    fn receive(&self, what: &str) -> Result<Vec<u8>> {
        let mut frame = None;
        wait(&format!("{}: {what}", self.driver), || {
            frame = self.next()?;
            Ok(frame.is_some())
        })?;
        frame.ok_or_else(|| "no frame".into())
    }

    /// Set the largest packet of the interface.
    fn limit(&self, bytes: i32) -> Result<()> {
        let mut request = request(&self.name)?;
        request.ifr_ifru.ifru_mtu = bytes;

        // SAFETY: The call reads a complete request.
        let status = unsafe {
            let fd = self.socket.as_raw_fd();
            libc::ioctl(fd, libc::SIOCSIFMTU as _, &raw mut request)
        };
        if status != 0 {
            let error = io::Error::last_os_error();
            return Err(format!("{}: {bytes} bytes: {error}", self.driver).into());
        }

        // The driver may restart the card.
        enable_pair([&self.name, &self.name])?;
        Ok(())
    }
}

/// Let one driver do everything that a program can ask for.
fn obeys(card: &Card, other: &Card, sender: &Card) -> Result<()> {
    let mut app = App::open("drivers")?;
    let _links = [
        app.install(Hook::Xdp(card.index, XdpMode::Driver), "obey")?,
        app.install(Hook::Xdp(other.index, XdpMode::Driver), "idle")?,
    ];
    let ports: DeviceMap = take(&mut app.object, "OTHER")?;
    ports.set(0, other.index, None::<&ProgramFd>)?;
    let send = |order| sender.send(&sender.frame(card, order, SIZE));
    let noted = |order: u8| {
        let what = format!("{}: order {order}", card.driver);
        wait(&what, || Ok(app.notes.count(order.into())? >= 1))?;
        app.noted(&what, order.into(), 1, SIZE as u64)
    };

    // Attaching may restart a card, which then loses frames for a while.
    wait("a frame through the card", || {
        send(order::PASS)?;
        std::thread::sleep(Duration::from_millis(10));
        Ok(card.next()?.is_some())
    })?;
    std::thread::sleep(Duration::from_millis(50));
    while card.next()?.is_some() {}

    // The second frame shows that the first is not merely late.
    send(order::DROP)?;
    send(order::PASS)?;
    noted(order::DROP)?;
    assert_eq!(card.receive("pass")?, sender.frame(card, order::PASS, SIZE));

    for order in [order::TRANSMIT, order::REDIRECT] {
        send(order)?;
        noted(order)?;
        let back = sender.receive("the frame came back")?;
        assert_eq!(back[..6], sender.address, "{}", card.driver);
        assert_eq!(back[6..12], [2, 0, 0, 0, 0, order], "{}", card.driver);
        assert_eq!(back[12..], sender.frame(card, order, SIZE)[12..]);
        assert_eq!(card.next()?, None);
    }
    let how = socket(&mut app, card, sender)?;
    writeln!(
        io::stdout(),
        "{}: pass, drop, transmit, redirect to {}, {how} to a socket",
        card.driver,
        other.driver
    )?;
    Ok(())
}

/// Pass a frame to an `AF_XDP` socket. The driver writes it into the memory
/// of the socket if it can.
fn socket(app: &mut App, card: &Card, sender: &Card) -> Result<&'static str> {
    // On arm64, virtio_net may be unable to share its own memory with the card.
    let direct = match card.driver {
        "vmxnet3" => false,
        "virtio_net" => cfg!(target_arch = "x86_64"),
        _ => true,
    };
    if card.driver == "vmxnet3" {
        let refused = Receiver::open(card.index, libc::XDP_ZEROCOPY).err();
        assert!(refused.is_some(), "{} writes to sockets", card.driver);
    }
    let mode = if direct {
        libc::XDP_ZEROCOPY
    } else {
        libc::XDP_COPY
    };
    let mut receiver = Receiver::open(card.index, mode)
        .map_err(|error| format!("{}: socket: {error}", card.driver))?;
    let sockets: Descriptors<u32> = take(&mut app.object, "SOCKETS")?;
    sockets.insert(&0, &receiver.socket, Update::Any)?;
    let frame = sender.frame(card, order::SOCKET, SIZE);
    let mut found = None;
    wait(&format!("{}: the socket's frame", card.driver), || {
        sender.send(&frame)?;
        std::thread::sleep(Duration::from_millis(10));
        found = receiver.next();
        Ok(found.is_some())
    })?;
    assert_eq!(found.as_deref(), Some(&frame[..]), "{}", card.driver);
    assert_eq!(card.next()?, None);
    Ok(if direct { "directly" } else { "copied" })
}

/// Receive a frame in several parts.
fn whole(card: &Card, sender: &Card) -> Result<()> {
    const LARGE: usize = 8000;
    let mut app = App::open("drivers")?;
    card.limit(9000)?;
    sender.limit(9000)?;
    let hook = Hook::Xdp(card.index, XdpMode::Driver);

    // A program that takes no parts needs the whole frame in one page.
    let simple = app.install(hook, "idle").is_ok();
    assert_eq!(simple, page_size() > 9000);
    let link = app.install(hook, "whole")?;
    let frame = sender.frame(card, order::PASS, LARGE);
    wait("the large frame", || {
        sender.send(&frame)?;
        std::thread::sleep(Duration::from_millis(10));
        Ok(app.notes.count(5)? > 0)
    })?;
    drop(link);
    assert_eq!(app.notes.value(5)?, (LARGE as u64) << 8 | 0xa5);
    writeln!(io::stdout(), "{}: {LARGE} bytes in parts", card.driver)?;
    Ok(())
}
