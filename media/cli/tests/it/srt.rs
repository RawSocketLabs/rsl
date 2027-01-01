//! Exercise the real caller and a small, deterministic UDP listener.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

use srt::handshake::{
    CONCLUSION, Extension, HSREQ, HSRSP, Handshake, INDUCTION, MAGIC, Parameters,
};
use srt::{Header, Measurements, Packet, Position, Rates, control};

use super::{folder, pipe, rejected_before_reading, rmedia, run, with_watchdog};

const LISTENER: u32 = 43;
const COOKIE: u32 = 0xfe12_3456;

fn listener() -> UdpSocket {
    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    udp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    udp
}

fn transmit(socket: &UdpSocket, packet: Packet<'_>) {
    let mut data = Vec::new();
    packet.write(&mut data).unwrap();
    assert_eq!(socket.send(&data).unwrap(), data.len());
}

fn read(socket: &UdpSocket) -> Vec<u8> {
    let mut data = vec![0; 1500];
    let n = socket.recv(&mut data).unwrap();
    data.truncate(n);
    data
}

fn induction(socket: &UdpSocket) -> Handshake {
    let mut bytes = [0; 1500];
    let (n, from) = socket.recv_from(&mut bytes).unwrap();
    socket.connect(from).unwrap();
    let request = Packet::decode(&bytes[..n]).unwrap();
    assert_eq!(request.destination, 0);
    let (hello, tail) = Handshake::read(request.payload).unwrap();
    assert_eq!(tail, b"");
    assert_eq!(hello.kind, INDUCTION);
    assert_eq!(hello.version, 4);
    assert_ne!(hello.socket, 0);
    assert!(hello.initial < 1 << 31);
    hello
}

fn repeated(packet: &Packet<'_>, previous: &[u8]) -> bool {
    matches!(
        packet.header,
        Header::Control {
            kind: control::HANDSHAKE,
            ..
        }
    ) && packet.destination == 0
        && packet.payload == previous
}

fn after_retries(socket: &UdpSocket, previous: &[u8]) -> Vec<u8> {
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < Duration::from_secs(5));
        let data = read(socket);
        if !repeated(&Packet::decode(&data).unwrap(), previous) {
            return data;
        }
    }
}

fn establish(socket: &UdpSocket, window: u32) -> (Handshake, Vec<u8>) {
    let hello = induction(socket);
    let challenge = Handshake {
        version: 5,
        extension: MAGIC,
        cookie: COOKIE,
        ..hello
    };
    let bytes = challenge.to_bytes().unwrap();

    // An incomplete response must not replace the outstanding request.
    transmit(
        socket,
        Packet::control(control::HANDSHAKE, 0, 0, hello.socket, &bytes[..12]),
    );
    transmit(
        socket,
        Packet::control(control::HANDSHAKE, 0, 1, hello.socket, &bytes),
    );
    let data = after_retries(socket, &hello.to_bytes().unwrap());
    let conclusion = Packet::decode(&data).unwrap();
    assert_eq!(conclusion.destination, 0);
    let (field, tail) = Handshake::read(conclusion.payload).unwrap();
    assert_eq!(field.kind, CONCLUSION);
    assert_eq!(field.cookie, COOKIE);
    assert_eq!(field.initial, hello.initial);
    let mut parts = Extension::read(tail);
    let request = parts.next().unwrap().unwrap();
    assert_eq!(request.kind, HSREQ);
    assert_eq!(Parameters::decode_exact(request.data).unwrap().send_ms, 150);
    assert_eq!(
        parts.next().unwrap().unwrap().stream_id().unwrap(),
        "studio/🎙"
    );
    assert!(parts.next().is_none());

    // The caller must honor a smaller MTU and the larger latency.
    let mut reply = Handshake {
        extension: 1,
        socket: LISTENER,
        mtu: 500,
        window,
        ..field
    }
    .to_bytes()
    .unwrap();
    let params = Parameters {
        version: 0x01_05_06,
        flags: 0xbf,
        receive_ms: 220,
        send_ms: 120,
    };
    Extension {
        kind: HSRSP,
        data: &params.to_bytes().unwrap(),
    }
    .append(&mut reply)
    .unwrap();
    transmit(
        socket,
        Packet::control(control::HANDSHAKE, 0, 2, hello.socket, &reply),
    );
    (hello, conclusion.payload.to_vec())
}

fn acknowledge(socket: &UdpSocket, id: u32, next: u32, serial: u32, available: u32) {
    let mut body = Measurements {
        next,
        rtt: 10_000,
        variation: 500,
        available,
    }
    .to_bytes()
    .unwrap();
    body.extend(
        Rates {
            packets: 0,
            capacity: 0,
            bytes: 0,
        }
        .to_bytes()
        .unwrap(),
    );
    transmit(
        socket,
        Packet::control(control::ACK, serial, serial, id, &body),
    );
}

#[test]
fn live_transport_recovers_the_last_packet_before_shutdown() {
    let expected = rmedia(&["extract", "x264.mp4", "-", "--track", "0", "--as", "ts"])
        .output()
        .unwrap();
    assert!(expected.status.success());
    let socket = listener();
    let address = socket.local_addr().unwrap().to_string();
    let task = thread::spawn(move || {
        with_watchdog(&[
            "srt",
            "x264.mp4",
            &address,
            "--video",
            "--stream-id",
            "studio/🎙",
            "--latency-ms",
            "150",
        ])
    });
    let (hello, conclusion) = establish(&socket, 8192);
    let mut stream = Vec::new();
    let mut next = hello.initial;
    let mut index = 0;
    let mut confirmations = 0;
    let mut missing = None;
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < Duration::from_secs(10));
        let data = after_retries(&socket, &conclusion);
        let packet = Packet::decode(&data).unwrap();
        assert_eq!(packet.destination, LISTENER);
        match packet.header {
            Header::Control {
                kind: control::ACK_ACK,
                info,
                ..
            } => {
                assert!(info <= index);
                assert_eq!(packet.payload, [0; 4]);
                confirmations += 1;
            }
            Header::Control {
                kind: control::SHUTDOWN,
                ..
            } => break,
            Header::Control {
                kind: control::KEEP_ALIVE,
                ..
            } => (),
            Header::Data {
                sequence,
                message,
                position: Position::Single,
                key: 0,
                retransmitted,
                ..
            } => {
                assert!(matches!(packet.payload.len(), 188 | 376));
                if sequence != next && retransmitted {
                    continue;
                }
                assert_eq!(sequence, next);
                assert_eq!(message, index + 1);
                if stream.len() + packet.payload.len() == expected.stdout.len() {
                    if !retransmitted {
                        missing = Some((packet.timestamp, packet.payload.to_vec()));
                        continue;
                    }
                    let (time, bytes) = missing.take().unwrap();
                    assert_eq!(time, packet.timestamp);
                    assert_eq!(bytes, packet.payload);
                }
                stream.extend_from_slice(packet.payload);
                next = (next + 1) & 0x7fff_ffff;
                index += 1;
                acknowledge(&socket, hello.socket, next, index, 128);
            }
            _ => panic!("unexpected header {:?}", packet.header),
        }
    }
    assert_eq!(stream, expected.stdout);
    assert!(missing.is_none());
    assert_eq!(confirmations, index);
    let (out, err, code) = task.join().unwrap();
    assert_eq!(code, Some(0), "{err}");
    assert!(out.contains("negotiated latency 220 ms, up to 376 MPEG-TS bytes"));
    assert!(out.contains(&format!("sent {index} messages, ")));
    assert!(!out.contains(", 0 retransmissions"));
}

#[test]
fn explicit_rejection_ends_the_handshake_without_sending_media() {
    let socket = listener();
    let address = socket.local_addr().unwrap().to_string();
    let task = thread::spawn(move || with_watchdog(&["srt", "talk.mp4", &address, "--video"]));
    let hello = induction(&socket);
    let reply = Handshake {
        kind: 1002,
        ..hello
    }
    .to_bytes()
    .unwrap();
    transmit(
        &socket,
        Packet::control(control::HANDSHAKE, 0, 0, hello.socket, &reply),
    );
    let (out, err, code) = task.join().unwrap();
    assert_eq!(code, Some(1));
    assert_eq!(out, "");
    assert!(err.contains("rejected the call with code 1002"), "{err}");
    socket.set_nonblocking(true).unwrap();
    let original = hello.to_bytes().unwrap();
    let mut buf = [0; 1500];
    loop {
        match socket.recv(&mut buf) {
            Ok(n) => assert!(repeated(&Packet::decode(&buf[..n]).unwrap(), &original)),
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            Err(error) => panic!("{error}"),
        }
    }
}

#[test]
fn preview_reads_a_pipe_and_never_contacts_the_listener() {
    let socket = listener();
    let address = socket.local_addr().unwrap().to_string();
    let folder = folder(&["talk.frag.mp4"]);
    let source = std::fs::read(folder.path().join("talk.frag.mp4")).unwrap();
    let (out, error, code) = pipe(
        &folder,
        &[
            "srt",
            "-",
            &address,
            "--track",
            "0",
            "--plan",
            "--payload-bytes",
            "1000",
            "--stream-id",
            "id\nnext",
        ],
        &source,
    );
    assert_eq!(code, Some(0), "{error}");
    let plan = String::from_utf8(out).unwrap();
    assert!(plan.contains("minimum latency 120 ms, up to 940 MPEG-TS bytes"));
    assert!(plan.contains("track 0 of piped input"));
    assert!(!plan.contains("id\nnext"));
    socket.set_nonblocking(true).unwrap();
    assert_eq!(
        socket.recv(&mut [0; 1500]).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
}

#[test]
fn reject_destination_and_stream_id_before_reading_the_pipe() {
    let folder = folder(&[]);
    for dest in [
        "0.0.0.0:9000",
        "127.0.0.1:0",
        "[::ffff:224.0.0.1]:7",
        "[ff02::1]:5",
        "255.255.255.255:9999",
    ] {
        rejected_before_reading(
            &folder,
            &["srt", "-", dest, "--video"],
            "error: SRT needs a unicast listener and a nonzero UDP port\n",
            2,
        );
    }
    for id in ["", &"x".repeat(513)] {
        rejected_before_reading(
            &folder,
            &["srt", "-", "127.0.0.1:9000", "--video", "--stream-id", id],
            "rmedia: expected an SRT stream name of 1 to 512 UTF-8 bytes without NUL\n",
            1,
        );
    }
    for invalid in [
        &["--payload-bytes", "187"][..],
        &["--payload-bytes", "1317"],
        &["--latency-ms", "0"],
        &["--track", "1"],
        &["--plan", "--json"],
    ] {
        let args = [
            &["srt", "talk.mp4", "127.0.0.1:9000", "--video"][..],
            invalid,
        ]
        .concat();
        assert_eq!(run(&args).2, Some(2));
    }
    let (_, err, code) = run(&[
        "srt",
        "talk.mp4",
        "127.0.0.1:9000",
        "--track",
        "1",
        "--plan",
    ]);
    assert_eq!(code, Some(1));
    assert!(err.contains("H.264"), "{err}");
}

#[test]
fn a_silent_listener_receives_only_stable_induction_retries() {
    let socket = listener();
    let address = socket.local_addr().unwrap().to_string();
    let (out, err, code) = with_watchdog(&["srt", "talk.mp4", &address, "--video"]);
    assert_eq!(code, Some(1));
    assert_eq!(out, "");
    assert!(err.contains("handshake within 3 seconds"), "{err}");
    socket.set_nonblocking(true).unwrap();
    let first = read(&socket);
    let mut count = 1;
    let mut buf = [0; 1500];
    loop {
        match socket.recv(&mut buf) {
            Ok(n) => {
                let packet = Packet::decode(&buf[..n]).unwrap();
                assert_eq!(packet.destination, 0);
                assert_eq!(packet.payload, Packet::decode(&first).unwrap().payload);
                assert_eq!(Handshake::read(packet.payload).unwrap().0.kind, INDUCTION);
                count += 1;
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            Err(error) => panic!("{error}"),
        }
    }
    assert!((2..=12).contains(&count), "{count} attempts");
}

#[test]
fn closed_window_is_bounded_even_after_the_first_message_was_acknowledged() {
    let socket = listener();
    let address = socket.local_addr().unwrap().to_string();
    let task = thread::spawn(move || {
        with_watchdog(&[
            "srt",
            "x264.mp4",
            &address,
            "--video",
            "--stream-id",
            "studio/🎙",
            "--latency-ms",
            "150",
        ])
    });
    let (hello, conclusion) = establish(&socket, 1);
    let start = Instant::now();
    let mut sent = false;
    let mut confirmed = false;
    loop {
        assert!(start.elapsed() < Duration::from_secs(5));
        let data = after_retries(&socket, &conclusion);
        let packet = Packet::decode(&data).unwrap();
        assert_eq!(packet.destination, LISTENER);
        match packet.header {
            Header::Control {
                kind: control::KEEP_ALIVE,
                ..
            } => (),
            Header::Data {
                sequence,
                retransmitted: false,
                ..
            } if !sent => {
                assert_eq!(sequence, hello.initial);

                // A batch of short datagrams must not delay the valid feedback.
                for _ in 0..32 {
                    socket.send(&[0; 12]).unwrap();
                }
                acknowledge(&socket, hello.socket, (sequence + 1) & 0x7fff_ffff, 3, 0);
                sent = true;
            }
            Header::Data {
                sequence,
                retransmitted: true,
                ..
            } if sent && !confirmed => {
                assert_eq!(sequence, hello.initial);
            }
            Header::Control {
                kind: control::ACK_ACK,
                info: 3,
                ..
            } if sent => {
                confirmed = true;
            }
            Header::Control {
                kind: control::SHUTDOWN,
                ..
            } => break,
            _ => panic!("unexpected header {:?}", packet.header),
        }
    }
    assert!(confirmed, "missing confirmation of the zero-credit ACK");
    let (out, err, code) = task.join().unwrap();
    assert_eq!(out, "");
    assert_eq!(code, Some(1));
    assert!(err.contains("fell behind the media clock"), "{err}");
}
