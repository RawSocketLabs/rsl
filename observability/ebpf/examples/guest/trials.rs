//! Test runs with settings: repeated, with contexts, on a chosen CPU, with a
//! checked sum and with frames that go on into the network stack.

use std::fs;
use std::io::{self, ErrorKind, Write};
use std::net::{Ipv4Addr, TcpListener, UdpSocket};
use std::thread::available_parallelism;
use std::time::Duration;

use rsl_ebpf::loader::{Descriptors, Update, take};
use rsl_ebpf::program::{ProgramError, TestRun};

use super::helpers::App;
use super::packets::{enable, synthetic};
use super::timers::load;
use super::{Result, page_size, part};

pub(super) fn run() -> Result<()> {
    enable(c"lo")?;
    let mut app = App::open("trials")?;
    for name in ["arrive", "colour", "spoil", "place", "find"] {
        part("trials: load", || load(&mut app, name))?;
    }
    part("trials: frames", || frames(&app))?;
    part("trials: buffers", || buffers(&app))?;
    part("trials: places", || places(&app))?;
    part("trials: lookups", || lookups(&mut app))?;
    part("trials: live", || live(&app))
}

/// The number of the Linux error that a run ends with.
fn refusal(run: TestRun<'_>) -> Option<i32> {
    let Err(ProgramError::Io(error)) = run.run(&mut []) else {
        return None;
    };
    error.raw_os_error()
}

fn words(bytes: &[u8]) -> Vec<u32> {
    let words = bytes.chunks_exact(4);
    words
        .map(|word| u32::from_ne_bytes(word.try_into().expect("four bytes")))
        .collect()
}

fn frames(app: &App) -> Result<()> {
    let program = app.program("arrive")?;
    let frame = synthetic();
    let run = program.test().frame(&frame).repeat(1000).run(&mut [])?;
    assert_eq!((run.return_value, run.data.len()), (2, 0));
    writeln!(io::stdout(), "each run took {} ns", run.duration_ns)?;
    app.noted("arrive", 0, 1000, 64)?;

    // Eight bytes of metadata come before the packet.
    let mut context = [0; 24];
    context[..4].copy_from_slice(&8u32.to_ne_bytes());
    let bytes = [&[7; 8][..], &frame].concat();
    let mut output = [0; 128];
    let test = program.test().frame(&bytes).context(&mut context);
    assert_eq!(test.run(&mut output)?.data, bytes);
    assert_eq!(words(&context), [8, 72, 0, 0, 0, 0]);
    app.noted("arrive", 0, 1001, 64)?;

    assert_eq!(refusal(program.test().frame(&frame).cpu(1)), Some(22));
    assert_eq!(refusal(program.test().frame(&frame).batch(1)), Some(22));
    Ok(())
}

fn buffers(app: &App) -> Result<()> {
    const MARK: usize = 2;
    let program = app.program("colour")?;
    let frame = synthetic();
    let mut context = [0; 12];
    context[MARK * 4..].copy_from_slice(&40u32.to_ne_bytes());
    let test = program.test().frame(&frame).context(&mut context);
    test.repeat(3).run(&mut [])?;
    assert_eq!(words(&context)[MARK], 43);
    app.noted("colour", 1, 3, 42)?;

    let spoil = app.program("spoil")?;
    spoil.test().frame(&frame).run(&mut [])?;
    let bad_message = Some(libc::EBADMSG);
    assert_eq!(refusal(spoil.test().frame(&frame).checksum()), bad_message);
    app.noted("spoil", 2, 2, 0)
}

fn places(app: &App) -> Result<()> {
    let program = app.program("place")?;
    let mut arguments = [5u64, 6].map(u64::to_ne_bytes).concat();
    let last = u32::from(available_parallelism()?.get() > 1);
    for (count, cpu) in (1..).zip([0, last, 0, last]) {
        let test = program.test().context(&mut arguments).cpu(cpu);
        test.run(&mut [])?;
        app.noted("place", 3, count, (u64::from(cpu) << 32) + 11)?;
    }
    let test = program.test().context(&mut arguments).cpu(64);
    assert_eq!(refusal(test), Some(libc::ENXIO));
    let test = program.test().context(&mut arguments).repeat(2);
    assert!(matches!(test.run(&mut []), Err(ProgramError::Mismatch)));
    let frame = synthetic();
    let test = program.test().frame(&frame);
    assert!(matches!(test.run(&mut []), Err(ProgramError::Mismatch)));
    assert!(matches!(program.test().send(), Err(ProgramError::Mismatch)));
    Ok(())
}

/// The start of a `struct bpf_sk_lookup` for a TCP connection.
fn lookup(port: u32) -> [u8; 72] {
    let mut context = [0; 72];
    let words = [(8, 2), (12, 6), (60, port)];
    for (at, word) in words {
        context[at..at + 4].copy_from_slice(&u32::to_ne_bytes(word));
    }
    context
}

fn lookups(app: &mut App) -> Result<()> {
    let servers: Descriptors<u32> = take(&mut app.object, "SERVERS")?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    servers.insert(&0, &listener, Update::Any)?;
    let program = app.program("find")?;
    for (count, port, found) in [(10, 4000, true), (20, 4001, false)] {
        let mut context = lookup(port);
        let run = program.test().context(&mut context).repeat(10);
        assert_eq!(run.run(&mut [])?.return_value, 1);
        let cookie = u64::from_ne_bytes(context[..8].try_into()?);
        assert_eq!(cookie, if found { servers.id(&0)? } else { 0 });
        app.noted("find", 4, count, found.into())?;
    }

    // The short form returns the choice too, also for a short context.
    let mut context = lookup(4000);
    assert_eq!(program.run(&mut context[..64])?, 1);
    assert_eq!(context[..8], servers.id(&0)?.to_ne_bytes());
    Ok(())
}

fn live(app: &App) -> Result<()> {
    let program = app.program("arrive")?;
    let mut frame = synthetic();

    // The stack checks the sum of the IP header, unlike the programs.
    let header = frame[14..34].chunks_exact(2);
    let sum: u32 = header
        .map(|pair| u32::from(u16::from_be_bytes([pair[0], pair[1]])))
        .sum();
    let sum = !u16::try_from((sum & 0xffff) + (sum >> 16))?;
    frame[24..26].copy_from_slice(&sum.to_be_bytes());

    // These frames look as if they came from outside, where Linux otherwise
    // distrusts loopback addresses.
    for name in ["route_localnet", "accept_local"] {
        fs::write(format!("/proc/sys/net/ipv4/conf/lo/{name}"), "1")?;
    }

    // Linux counts a whole page for each frame that waits at a socket.
    fs::write(
        "/proc/sys/net/core/rmem_default",
        (page_size() * 64).to_string(),
    )?;
    let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 5001))?;
    receiver.set_read_timeout(Some(Duration::from_secs(5)))?;
    let before = app.notes.count(0)?;
    program.test().frame(&frame).repeat(5).batch(2).send()?;
    app.noted("arrive", 0, before + 5, 64)?;
    let mut data = [0; 64];
    for _ in 0..5 {
        let (len, from) = receiver.recv_from(&mut data)?;
        assert_eq!((&data[..len], from.port()), (&frame[42..], 5000));
    }
    receiver.set_nonblocking(true)?;
    let rest = receiver.recv(&mut data).map_err(|error| error.kind());
    assert_eq!(rest, Err(ErrorKind::WouldBlock));

    let Err(ProgramError::Io(error)) = program.test().frame(&frame).batch(257).send() else {
        return Err("Linux took a batch of 257 frames".into());
    };
    assert_eq!(error.raw_os_error(), Some(libc::E2BIG));
    writeln!(io::stdout(), "five live frames reached a socket")?;
    Ok(())
}
