//! Make the object `extensions` call the kernel's functions for packet
//! queues, congestion control, `io_uring` and input devices.

use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, UdpSocket};
use std::os::fd::AsRawFd;
use std::thread;
use std::time::{Duration, Instant};

use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;

use super::helpers::App;
use super::packets::enable;
use super::structures::{Input, Queue, attach, connect, enter, new_ring, set, wait, window};
use super::{Result, part};

/// Where a program that runs often leaves its failures.
const FAILURES: u32 = 32;

pub(super) fn run() -> Result<()> {
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let object = fs::read("/extensions.o")?;
    let image = Image::parse(&object)?;
    let mut app = App::load("extensions", &image.bind_for(&Globals::default(), &btf)?)?;
    let loopback = enable(c"lo")?;
    part("extensions: queue", || {
        queue(&mut app, &btf, loopback.get())
    })?;
    part("extensions: congestion", || congestion(&mut app, &btf))?;
    part("extensions: ring", || ring(&mut app, &btf))?;
    part("extensions: device", || device(&mut app, &btf))
}

/// Check a program that ran at least once, and never failed.
pub(super) fn often(app: &App, name: &str, slot: u32) -> Result<()> {
    if app.notes.count(slot + FAILURES)? > 0 {
        app.clean(name, slot + FAILURES)?;
    }
    app.clean(name, slot)?;
    assert!(app.notes.count(slot)? > 0, "{name} did not run");
    Ok(())
}

/// Packets that arrive late, push each other out, or end with their queue.
fn queue(app: &mut App, btf: &Btf<'_>, device: u32) -> Result<()> {
    let link = attach(app, "LATE", btf)?;
    let queue = Queue::add(device, b"rsl_late\0")?;
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let address = socket.local_addr()?;
    let mut data = [0; 16];

    let start = Instant::now();
    socket.send_to(b"hello", address)?;
    assert_eq!(socket.recv(&mut data)?, 5);
    assert!(start.elapsed() >= Duration::from_millis(20));
    assert_eq!(&data[..5], b"hello");
    assert!(app.notes.count(2)? > 0, "the queue asked to run again");
    app.noted("release", 3, 1, 1)?;
    assert_eq!(app.notes.count(1)?, 0);

    // The short packet replaces the long one, which would wait for an hour.
    socket.send_to(b"hello, long", address)?;
    socket.send_to(b"hello", address)?;
    assert_eq!(socket.recv(&mut data)?, 5);
    app.noted("keep", 1, 1, 1)?;
    app.noted("release", 3, 2, 1)?;

    // This one is still there when the queue ends.
    socket.send_to(b"hello, long", address)?;
    assert_eq!(app.notes.count(4)?, 0);
    queue.remove()?;
    wait("the end of the queue", || Ok(app.notes.count(4)? == 1))?;
    often(app, "examine", 0)?;
    drop(link);
    writeln!(io::stdout(), "a queue that delays packets")?;
    Ok(())
}

fn congestion(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    let link = attach(app, "RENO", btf)?;
    let mut streams = connect("rsl_reno")?;
    assert!(window(&mut streams)? >= 10);
    often(app, "reno", 5)?;
    drop((streams, link));

    let link = attach(app, "CUBIC", btf)?;
    let mut streams = connect("rsl_cubic")?;
    assert!(window(&mut streams)? >= 10);
    app.noted("begin", 6, 1, 1)?;
    for (slot, name) in [(7, "resume"), (8, "sample")] {
        assert!(app.notes.count(slot)? > 0, "{name}");
    }
    often(app, "cubic", 9)?;
    drop((streams, link));
    writeln!(io::stdout(), "the kernel's congestion control")?;
    Ok(())
}

fn ring(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    /// Take the requests in the order in which they are in memory.
    const NO_ARRAY: u32 = 1 << 16;
    let ring = new_ring(NO_ARRAY)?;
    set(app, "LOOP", "ring_fd", ring.as_raw_fd().into())?;
    let link = attach(app, "LOOP", btf)?;
    enter(&ring)?;
    app.passed("submit", 10, 1)?;
    app.passed("completed", 11, 1)?;
    drop(link);
    writeln!(io::stdout(), "a request from inside io_uring")?;
    Ok(())
}

/// Play the device until the kernel has sent it one report and asked it for
/// another.
fn answer(input: &mut Input) -> Result<Vec<u8>> {
    const OUTPUT: u32 = 6;
    const QUESTION: u32 = 9;
    const ANSWER: u32 = 10;

    /// Data, its size and the kind of the report.
    const SIZE: usize = 4 + 4096;
    let mut sent = None;
    let mut asked = false;
    let start = Instant::now();
    let mut event = vec![0; 4400];
    while sent.is_none() || !asked {
        if start.elapsed() > Duration::from_secs(5) {
            return Err(format!("the device got {sent:?}, and a question: {asked}").into());
        }
        match input.control.read(&mut event) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(1));
                continue;
            }
            Err(error) => return Err(error.into()),
        }
        match u32::from_ne_bytes(event[..4].try_into()?) {
            OUTPUT => {
                let size = u16::from_ne_bytes(event[SIZE..SIZE + 2].try_into()?);
                sent = Some(event[4..4 + usize::from(size)].to_vec());
            }
            QUESTION => {
                // The number of the question, no error, and the report.
                let mut reply = ANSWER.to_ne_bytes().to_vec();
                reply.extend(&event[4..8]);
                reply.extend(0u16.to_ne_bytes());
                reply.extend(5u16.to_ne_bytes());
                reply.extend([0, 9, 8, 7, 6]);
                input.control.write_all(&reply)?;
                asked = true;
            }
            _ => {}
        }
    }
    sent.ok_or_else(|| "no report".into())
}

fn device(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    /// `EDEADLOCK`: Linux lets a report that a program sent cause no other.
    const NESTED: u64 = libc::EDEADLOCK.unsigned_abs() as u64;
    let Some(mut input) = Input::new()? else {
        return Ok(());
    };

    // SAFETY: The descriptor is open, and the call takes only numbers.
    if unsafe { libc::fcntl(input.control.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    set(app, "DEVICE", "hid_id", input.number.into())?;
    let link = attach(app, "DEVICE", btf)?;

    // Attaching connects the device again, which takes a moment.
    wait("the report", || {
        input.report([1, 2, 3, 4])?;
        Ok(app.notes.count(13)? > 0)
    })?;
    assert_eq!(app.notes.value(13)?, 0x0102_0304);
    assert_eq!(app.notes.value(14)?, 0, "the program sent a report");
    assert_eq!(app.notes.value(15)?, NESTED);
    assert_eq!(app.notes.count(15)?, app.notes.count(13)?);

    app.object
        .program_mut("talk")
        .ok_or("missing program")?
        .load()?;
    let mut number = [0; 8];
    number[..4].copy_from_slice(&input.number.to_ne_bytes());
    let program = app.program("talk")?;
    let sent = thread::scope(|scope| {
        // Linux ends the ring of the previous part later, and interrupts the
        // thread that used it. The program would stop waiting for the device.
        let talk = scope.spawn(|| program.run(&mut number).map(drop));
        let sent = answer(&mut input);
        talk.join().map_err(|_| "a check failed")??;
        sent
    });
    app.passed("talk", 12, 1)?;
    assert_eq!(sent?, [0, 1, 2, 3, 4]);
    app.noted("event", 16, 1, 0x0009_0807)?;
    app.noted("event", 17, 1, NESTED)?;
    drop(link);
    writeln!(io::stdout(), "reports of an input device")?;
    Ok(())
}
