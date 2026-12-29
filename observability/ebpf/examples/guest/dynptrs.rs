//! Run the programs of the object `dynptrs`, which view packets, ring events,
//! map values and files whose sizes they learn when they run.

use std::ffi::CStr;
use std::fs::{self, File, OpenOptions};
use std::net::UdpSocket;
use std::num::NonZeroU32;
use std::os::fd::AsFd;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use rsl_ebpf::Plain;
use rsl_ebpf::btf::Btf;
use rsl_ebpf::globals::Globals;
use rsl_ebpf::image::Image;
use rsl_ebpf::loader::{Array, Events, take};
use rsl_ebpf::program::{Hook, XdpMode};
use rsl_ebpf::ring::{self, Fault};

use super::helpers::App;
use super::packets::{enable, synthetic};
use super::timers::{call, load};
use super::{Result, mount, page_size, part};

const MAGIC: &[u8; 8] = b"RSLBYTES";

/// What the kernel needs for a cipher.
#[derive(Clone, Copy, Plain)]
#[repr(C)]
struct Parameters {
    kind: [u8; 14],
    reserved: [u8; 2],
    algorithm: [u8; 128],
    key: [u8; 256],
    key_len: u32,
    tag_len: u32,
}

pub(super) fn run() -> Result<()> {
    enable(c"lo")?;
    let kernel = fs::read("/sys/kernel/btf/vmlinux")?;
    let btf = Btf::parse(&kernel)?;
    let bytes = fs::read("/dynptrs.o")?;
    let image = Image::parse(&bytes)?;

    // Another process can write to a pinned ring, so it needs unsafe code.
    let path = Path::new("/sys/fs/bpf/numbers");
    let mut pinned = image.bind_for(&Globals::default(), &btf)?;
    pinned.map_pin_path("NUMBERS", path)?;
    let mut object = pinned.load()?;
    assert!(object.sender::<u64>("NUMBERS").is_err());
    assert!(object.map("NUMBERS").is_some());
    fs::remove_file(path)?;

    let mut app = App::load("dynptrs", &image.bind_for(&Globals::default(), &btf)?)?;
    call(&mut app, "memory", 0)?;

    let mut events = app.object.events::<[u8]>("EVENTS")?;
    part("dynptrs: wakes", || wakes(&mut app, &mut events))?;
    part("dynptrs: sizes", || sizes(&mut app, &mut events))?;
    part("dynptrs: packets", || packets(&mut app, &mut events))?;
    assert!(events.read()?.is_none());

    let hook = Hook::BtfTracePoint("netif_receive_skb", &btf);
    let link = app.install(hook, "received")?;
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    socket.send_to(MAGIC, socket.local_addr()?)?;
    drop(link);
    app.passed("received", 4, 1)?;

    part("dynptrs: requests", || requests(&mut app, &mut events))?;
    part("dynptrs: metadata", || metadata(&mut app))?;
    part("dynptrs: files", || files(&mut app, &btf))?;
    part("dynptrs: encrypt", || encrypt(&mut app))
}

/// Only one of these ways to send ends the sleep of a reader early.
fn wakes(app: &mut App, events: &mut Events<[u8]>) -> Result<()> {
    let quiet = sleep(app, events, ("quiet", 10), Duration::from_millis(200))?;
    assert!(quiet >= Duration::from_millis(200), "woken after {quiet:?}");
    assert_eq!(events.read()?, Some(&1u64.to_ne_bytes()[..]));
    assert!(events.read()?.is_none());

    let loud = sleep(app, events, ("loud", 11), Duration::from_secs(5))?;
    assert!(loud < Duration::from_secs(4), "asleep for {loud:?}");
    assert_eq!(events.read()?, Some(&2u64.to_ne_bytes()[..]));
    assert!(events.read()?.is_none());
    Ok(())
}

/// How long a reader waits for the event that a program sends meanwhile.
fn sleep(
    app: &mut App,
    events: &Events<[u8]>,
    (name, slot): (&str, u32),
    timeout: Duration,
) -> Result<Duration> {
    let ring = events.as_fd();
    thread::scope(|scope| {
        let reader = scope.spawn(move || {
            let start = Instant::now();
            ring::wait([Some(ring)], timeout).map(|ready| (ready, start.elapsed()))
        });
        thread::sleep(Duration::from_millis(50));
        call(app, name, slot)?;
        let ([ready], elapsed) = reader.join().map_err(|_| "the reader failed")??;
        assert!(ready, "{name} sent nothing");
        Ok(elapsed)
    })
}

/// Records that go from the host to a program.
fn requests(app: &mut App, events: &mut Events<[u8]>) -> Result<()> {
    // Another type than the program's, to send a record of a wrong size.
    let mut numbers = app.object.sender::<[u8]>("NUMBERS")?;
    assert!(app.object.sender::<u64>("NUMBERS").is_err());
    assert!(app.object.sender::<u64>("EVENTS").is_err());
    load(app, "add")?;
    assert_eq!(add(app)?, [0, 0]);
    for number in [1u64, 100, 7] {
        assert!(numbers.send(&number.to_ne_bytes())?);
    }
    assert!(numbers.send(&[1; 4])?);
    drop(numbers.reserve(8)?.ok_or("no room")?);
    assert_eq!(numbers.unread()?, 64);
    assert_eq!(add(app)?, [2, 101]);
    assert_eq!(numbers.unread()?, 32);
    assert_eq!(add(app)?, [2, 7], "the short record is only counted");

    // Three times the size of the ring, which has one page. On x86-64 it takes
    // 256 of these records.
    let page = page_size();
    let full = page / 16;
    for _ in 0..3 {
        assert!(numbers.wait(8, Duration::ZERO)?);
        for _ in 0..full {
            assert!(numbers.send(&2u64.to_ne_bytes())?);
        }
        assert!(!numbers.send(&[])?);
        assert!(!numbers.wait(8, Duration::ZERO)?);
        assert_eq!(add(app)?, [full, 2 * full]);
    }
    assert!(matches!(
        numbers.send(&vec![0; usize::try_from(page)? - 7]),
        Err(Fault::Oversize)
    ));

    // These records take 24 bytes each, so a full ring still has 16 bytes left.
    let wide = [2u64.to_ne_bytes(); 2].concat();
    let full = page / 24;
    for _ in 0..full {
        assert!(numbers.send(&wide)?);
    }
    assert!(!numbers.send(&wide)?);
    assert!(numbers.wait(8, Duration::ZERO)?);
    let start = Instant::now();
    assert!(!numbers.wait(16, Duration::from_millis(50))?);
    assert!(start.elapsed() >= Duration::from_millis(50));

    // A program that makes room wakes a host that sleeps.
    let sender = &mut numbers;
    thread::scope(|scope| {
        let waiting = scope.spawn(move || {
            let start = Instant::now();
            let room = sender.wait(16, Duration::from_secs(5));
            room.map(|room| (room, start.elapsed()))
                .map_err(|error| error.to_string())
        });
        thread::sleep(Duration::from_millis(50));
        assert_eq!(add(app)?, [full, 2 * full]);
        let (room, elapsed) = waiting.join().map_err(|_| "the writer failed")??;
        assert!(room && elapsed < Duration::from_secs(4), "{elapsed:?}");
        Result::Ok(())
    })?;

    assert!(numbers.send(&9u64.to_ne_bytes())?);
    load(app, "last")?;
    app.program("last")?.run(&mut [])?;
    app.noted("last", 15, 1, 9)?;

    let mut texts = app.object.sender::<[u8]>("TEXTS")?;
    load(app, "echo")?;
    let long = [b'x'; 3000];
    let mut calls = 0;
    for round in [
        &[&b"a"[..], b"user", b"ring"][..],
        &[&long],
        &[&long, b"end"],
    ] {
        for text in round {
            assert!(texts.send(text)?);
        }
        calls += 1;
        app.program("echo")?.run(&mut [])?;
        app.passed("echo", 14, calls)?;
        for text in round {
            assert_eq!(events.read()?, Some(*text));
        }
        assert!(events.read()?.is_none());
    }
    Ok(())
}

/// Number of records that the program took, and their sum.
fn add(app: &mut App) -> Result<[u64; 2]> {
    let mut context = [0; 16];
    app.program("add")?.run(&mut context)?;
    let (count, sum) = context.split_at(8);
    Ok([
        u64::from_ne_bytes(count.try_into()?),
        u64::from_ne_bytes(sum.try_into()?),
    ])
}

/// An XDP program leaves data in front of a packet for a later program.
fn metadata(app: &mut App) -> Result<()> {
    let index = NonZeroU32::MIN;
    let links = (
        app.install(Hook::Xdp(index, XdpMode::Generic), "mark")?,
        app.install(Hook::Tcx(index), "marked")?,
    );
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    socket.send_to(MAGIC, socket.local_addr()?)?;
    drop(links);
    app.passed("mark", 12, 1)?;
    app.passed("marked", 13, 1)
}

/// Events with as many bytes as the caller asks for.
fn sizes(app: &mut App, events: &mut Events<[u8]>) -> Result<()> {
    load(app, "events")?;
    let text = c"path/name";
    let command = fs::read_to_string("/proc/self/comm")?;
    let command = command.trim_end().as_bytes();
    for (calls, len) in [(1, 1usize), (2, 300), (3, 4095)] {
        let bytes: Vec<u8> = (0..=250).cycle().take(len).collect();
        let addresses = [bytes.as_ptr() as u64, len as u64, text.as_ptr() as u64];
        let mut context: Vec<u8> = addresses
            .iter()
            .flat_map(|word| word.to_ne_bytes())
            .collect();
        app.program("events")?.run(&mut context)?;
        app.passed("events", 1, calls)?;
        for kind in 1..=3u32 {
            let event = events.read()?.ok_or("missing event")?;
            assert_eq!(event.len(), 8 + len);
            assert_eq!(event[..4], kind.to_ne_bytes());
            assert_eq!(event[4..8], u32::try_from(8 + len)?.to_ne_bytes());
            assert_eq!(event[8..], bytes, "event {kind} of {len} bytes");
        }

        let event = events.read()?.ok_or("missing text")?;
        for at in [8, 24] {
            assert_eq!(CStr::from_bytes_until_nul(&event[at..])?, text);
        }
        assert_eq!(event[40..44], *b"pat\0");
        assert_eq!(event[44..44 + command.len()], *command);
        assert_eq!(event[44 + command.len()], 0);
        assert_eq!(event[60..62], command[..2]);
        assert_eq!(event[62], 0xaa, "two texts of ten bytes");
        assert_eq!(usize::from(event[63]), 0x40 + command.len() + 1);
        assert!(events.read()?.is_none(), "a failed event reached the host");
    }
    Ok(())
}

fn packets(app: &mut App, events: &mut Events<[u8]>) -> Result<()> {
    let mut frame = synthetic();
    frame[44] = 12;
    let (_, changed) = app.frame("packet", 2, &frame)?;
    assert_eq!(changed[42], 0xaa);
    let event = events.read()?.ok_or("missing packet event")?;
    assert_eq!(event[0], 5);
    assert_eq!(event[1..], changed[42..54]);

    load(app, "frame")?;
    let mut output = vec![0; 9000];
    let data = app
        .program("frame")?
        .test_run(&[7; 9000], &mut output)?
        .data
        .to_vec();
    app.passed("frame", 3, 1)?;
    assert_eq!(data[8996..], [1, 0, 0, 0]);
    assert!(data[..8996].iter().all(|byte| *byte == 7));
    Ok(())
}

/// Look into files as they are opened.
fn files(app: &mut App, btf: &Btf<'_>) -> Result<()> {
    fs::create_dir_all("/files")?;
    mount(c"tmpfs", c"/files")?;
    let mut contents = vec![1; 6000];
    contents[..8].copy_from_slice(MAGIC);
    fs::write("/files/magic", contents)?;
    let value = b"label";

    // SAFETY: Both names are terminated, and the value has the given length.
    let status = unsafe {
        libc::setxattr(
            c"/files/magic".as_ptr(),
            c"user.rsl".as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
        )
    };
    assert_eq!(status, 0, "{}", std::io::Error::last_os_error());
    for (name, hook, slot) in [
        ("waiting", "file_post_open", 5),
        ("quick", "file_open", 6),
        ("attribute", "file_post_open", 9),
    ] {
        let link = app.install(Hook::Lsm(hook, btf), name)?;
        File::open("/files/magic")?;

        // The programs leave a file alone that they may not read.
        OpenOptions::new().write(true).open("/files/magic")?;
        drop(link);
        app.passed(name, slot, 1)?;
    }
    Ok(())
}

/// Encrypt a block with the example of appendix B of FIPS 197.
fn encrypt(app: &mut App) -> Result<()> {
    let parameters: Array<Parameters> = take(&mut app.object, "PARAMETERS")?;
    let mut wanted = Parameters {
        kind: [0; 14],
        reserved: [0; 2],
        algorithm: [0; 128],
        key: [0; 256],
        key_len: 16,
        tag_len: 0,
    };
    wanted.kind[..8].copy_from_slice(b"skcipher");
    wanted.algorithm[..8].copy_from_slice(b"ecb(aes)");
    wanted.key[..16].copy_from_slice(&0x2b7e_1516_28ae_d2a6_abf7_1588_09cf_4f3c_u128.to_be_bytes());
    parameters.set(0, &wanted)?;
    call(app, "prepare", 7)?;

    let mut frame = synthetic();
    frame[42..58].copy_from_slice(&0x3243_f6a8_885a_308d_3131_98a2_e037_0734_u128.to_be_bytes());
    let (_, changed) = app.frame("encrypt", 8, &frame)?;
    let expected = 0x3925_841d_02dc_09fb_dc11_8597_196a_0b32_u128;
    assert_eq!(changed[42..58], expected.to_be_bytes());
    Ok(())
}
