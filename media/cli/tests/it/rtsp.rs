//! One server process and a real interleaved TCP connection per test.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use media::rtp::{AacHbr, H264Assembler, Packet};
use rtsp::{Error, Item, Line, Message};

use super::{folder, pipe, rejected_before_reading, rmedia, run};

const LIMIT: Duration = Duration::from_secs(10);

/// Reap the server on failed assertions as well as on success.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

/// A client that retains unread bytes after each response or frame.
struct Player {
    /// Local one-shot server.
    server: Server,

    /// One connection for control, RTP and RTCP.
    socket: TcpStream,

    /// URL printed after the ephemeral port has been assigned.
    url: String,

    /// Bytes that have not been consumed yet.
    buffer: Vec<u8>,
}

impl Player {
    fn start(clip: &str, flags: &[&str]) -> Self {
        let mut server = Server(
            rmedia(&["rtsp", clip, "127.0.0.1:0"])
                .args(flags)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let stdout = server.0.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            BufReader::new(stdout).read_line(&mut line).unwrap();
            tx.send(line).ok();
        });
        let url = rx
            .recv_timeout(LIMIT)
            .expect("server ready")
            .trim()
            .to_owned();
        let address = url
            .strip_prefix("rtsp://")
            .unwrap()
            .strip_suffix("/media/")
            .unwrap();
        let socket = TcpStream::connect(address).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        socket.set_write_timeout(Some(LIMIT)).unwrap();
        socket.set_nodelay(true).unwrap();
        Self {
            server,
            socket,
            url,
            buffer: Vec::new(),
        }
    }

    fn send(&mut self, request: &str) {
        self.socket
            .write_all(request.replace('@', &self.url).as_bytes())
            .unwrap();
    }

    fn next(&mut self) -> Vec<u8> {
        loop {
            match Item::parse(&self.buffer) {
                Ok((_, rest)) => {
                    let size = self.buffer.len() - rest.len();
                    return self.buffer.drain(..size).collect();
                }
                Err(Error::Incomplete) => (),
                Err(error) => panic!("{error}"),
            }
            let mut chunk = [0; 2048];
            let count = self.socket.read(&mut chunk).unwrap();
            assert!(count > 0, "unexpected end of RTSP stream");
            self.buffer.extend_from_slice(&chunk[..count]);
        }
    }

    fn setup(&mut self) -> String {
        self.send("SETUP @trackID=0 RTSP/1.0\r\nCSeq: 3\r\nTransport: RTP/AVP/TCP;unicast;interleaved=4-9\r\n\r\n");
        let bytes = self.next();
        let reply = response(&bytes, "3");
        let transport = reply.headers.single("Transport").unwrap().unwrap();
        assert!(transport.contains("interleaved=4-9"));
        reply.headers.single("Session").unwrap().unwrap().to_owned()
    }

    fn resume(&mut self, session: &str, seq: u16) {
        assert_eq!(self.buffer, [] as [u8; 0]);
        self.socket
            .set_read_timeout(Some(Duration::from_millis(175)))
            .unwrap();
        let error = self.socket.read(&mut [0]).unwrap_err();
        assert!(matches!(
            error.kind(),
            ErrorKind::WouldBlock | ErrorKind::TimedOut
        ));
        self.socket.set_read_timeout(Some(LIMIT)).unwrap();

        // Interleaved receiver report, keepalive and resume over one stream.
        self.socket
            .write_all(b"$\x09\x00\x08\x80\xc9\x00\x01\x00\x00\x00\x01")
            .unwrap();
        self.send(&format!(
            "GET_PARAMETER @ RTSP/1.0\r\nCSeq: 6\r\nSession: {session}\r\n\r\n\
                 PLAY @ RTSP/1.0\r\nCSeq: 7\r\nSession: {session}\r\n\r\n"
        ));
        response(&self.next(), "6");
        let reply = self.next();
        let resumed = response(&reply, "7")
            .headers
            .single("RTP-Info")
            .unwrap()
            .unwrap();
        assert!(resumed.contains(&format!(";seq={seq};")));
    }

    fn finish(mut self, expected_error: Option<&str>) {
        let start = Instant::now();
        let status = loop {
            if let Some(status) = self.server.0.try_wait().unwrap() {
                break status;
            }
            assert!(start.elapsed() < LIMIT, "server did not exit");
            thread::sleep(Duration::from_millis(10));
        };
        let mut error = String::new();
        self.server
            .0
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut error)
            .unwrap();
        assert_eq!(status.success(), expected_error.is_none(), "{error}");
        if let Some(text) = expected_error {
            assert!(error.contains(text), "{error}");
        } else {
            assert_eq!(error, "");
        }
    }
}

fn response<'a>(bytes: &'a [u8], sequence: &str) -> Message<'a> {
    let (Item::Message(msg), []) = Item::parse(bytes).unwrap() else {
        panic!("expected one response")
    };
    assert!(
        matches!(msg.line, Line::Response { status: 200, .. }),
        "{msg:?}"
    );
    assert_eq!(msg.headers.single("CSeq"), Ok(Some(sequence)));
    msg
}

#[test]
fn preview_never_binds_and_trimmed_audio_requires_permission_before_binding() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    for (file, flag, needed, mapping) in [
        ("talk.mp4", "--aac", 90, "97 MPEG4-GENERIC/48000/1"),
        ("talk.opus", "--opus", 80, "111 opus/48000/2"),
    ] {
        let args = ["rtsp", file, &address, flag];
        let preview = run(&[&args[..], &["--plan"]].concat());
        assert_eq!(preview.2, Some(0), "{preview:?}");
        assert!(preview.0.contains(&format!("{needed} bytes needed")));
        assert!(preview.0.ends_with("sending requires --include-trimmed\n"));
        let sdp = run(&[&args[..], &["--plan", "--sdp"]].concat());
        assert_eq!(sdp.2, Some(0), "{sdp:?}");
        assert!(sdp.0.contains(&format!("a=rtpmap:{mapping}\r\n")));
        assert!(sdp.0.ends_with("a=control:trackID=0\r\n"));
        let refused = run(&args);
        assert!(refused.0.is_empty() && refused.1.contains("--include-trimmed"));
        let small = run(&[&args[..], &["--plan", "--packet-bytes", "79"]].concat());
        assert!(small.1.contains(&format!("--packet-bytes {needed}")));
    }
    let dir = folder(&["talk.mp4"]);
    let input = std::fs::read(dir.path().join("talk.mp4")).unwrap();
    let (sdp, err, code) = pipe(
        &dir,
        &["rtsp", "-", "[::1]:0", "--track", "0", "--plan", "--sdp"],
        &input,
    );
    assert_eq!(code, Some(0), "{err:?}");
    let text = std::str::from_utf8(&sdp).unwrap();
    assert!(text.contains("IN IP6 ::1\r\n") && text.contains("c=IN IP6 ::\r\n"));
    assert!(text.contains("a=control:*\r\na=range:npt=0-2.002\r\nm=video 0 RTP/AVP 96\r\n"));
    assert!(text.contains("a=fmtp:96 packetization-mode=1;profile-level-id=640015\r\n"));
}

#[test]
fn bad_options_do_not_read_stdin() {
    let dir = folder(&[]);
    rejected_before_reading(
        &dir,
        &["rtsp", "-", "0.0.0.0:0", "--video"],
        "error: use a local unicast IPv4 or unscoped IPv6 address\n",
        2,
    );
    rejected_before_reading(
        &dir,
        &["rtsp", "-", "--video", "--packet-bytes", "14"],
        "error: use --packet-bytes of at least 15\n",
        2,
    );
    for flags in [
        &["--video", "--sdp"][..],
        &["--opus", "--aac"],
        &["--video", "--track", "0"],
        &["--video", "--include-trimmed"],
        &["--video", "--plan", "--json"],
        &[],
    ] {
        let reply = run(&[&["rtsp", "-"][..], flags].concat());
        assert_eq!(reply.2, Some(2), "{reply:?}");
    }
}

#[test]
fn pause_keeps_the_pending_fragment_and_the_final_report_counts_only_sent_packets() {
    let mut player = Player::start("x264.mp4", &["--video", "--packet-bytes", "80"]);
    player.send("OPTIONS * RTSP/1.0\r\nCSeq: 1\r\n\r\nDES");
    player.send("CRIBE @ RTSP/1.0\r\nCSeq: 2\r\nAccept: application/sdp\r\n\r\n");
    response(&player.next(), "1");
    let bytes = player.next();
    let description = response(&bytes, "2");
    assert_eq!(
        description.headers.single("Content-Base"),
        Ok(Some(player.url.as_str()))
    );
    assert!(description.body.ends_with(b"a=control:trackID=0\r\n"));

    let session = player.setup();
    player.send(&format!(
        "PLAY @ RTSP/1.0\r\nCSeq: 4\r\nSession: {session}\r\nRange: npt=0-1\r\n\r\n"
    ));
    let reply = player.next();
    let info = response(&reply, "4")
        .headers
        .single("RTP-Info")
        .unwrap()
        .unwrap();
    let mut assembler = H264Assembler::new(96, 1 << 20);
    let mut next: Option<(u32, u16)> = None;
    let mut first = None;
    let mut pictures = 0;
    let mut packets = 0_u32;
    let mut octets = 0_u32;
    let mut asked = false;
    let mut paused = false;
    loop {
        let bytes = player.next();
        let (item, []) = Item::parse(&bytes).unwrap() else {
            panic!()
        };
        let Item::Frame(frame) = item else {
            assert!(asked && !paused);
            response(&bytes, "5");
            player.resume(&session, next.unwrap().1);
            paused = true;
            continue;
        };
        let data = frame.data;
        if frame.channel == 9 {
            if data.len() == 56 {
                continue;
            }
            let (ssrc, _) = next.unwrap();
            assert_eq!(&data[20..24], &packets.to_be_bytes());
            assert_eq!(&data[24..28], &octets.to_be_bytes());
            assert_eq!(&data[56..60], &[0x81, 203, 0, 1]);
            assert_eq!(&data[60..], &u32::to_be_bytes(ssrc));
            break;
        }
        assert_eq!(frame.channel, 4);
        assert!(data.len() <= 80);
        let packet = Packet::decode(data).unwrap();
        let header = packet.header;
        if let Some(expected) = next {
            assert_eq!(expected, (header.ssrc, header.sequence));
        } else {
            assert_eq!(
                info,
                format!(
                    "url={}trackID=0;seq={};rtptime={}",
                    player.url, header.sequence, header.timestamp
                )
            );
        }
        next = Some((header.ssrc, header.sequence.wrapping_add(1)));
        let start = *first.get_or_insert(header.timestamp);
        assert_eq!(header.timestamp.wrapping_sub(start), 3750 * pictures);
        let units = assembler.push(&packet).unwrap();
        assert!(!units.interrupted());
        let _ = units.count();
        packets += 1;
        octets += u32::try_from(packet.payload.len()).unwrap();
        pictures += u32::from(header.marker);
        if !asked && packet.payload[0] & 31 == 28 && packet.payload[1] & 0x80 != 0 {
            player.send(&format!(
                "PAUSE @ RTSP/1.0\r\nCSeq: 5\r\nSession: {session}\r\n\r\n"
            ));
            asked = true;
        }
    }
    assert!(paused && !assembler.reset());
    assert_eq!(pictures, 24);
    player.finish(None);
}

#[test]
fn a_player_can_leave_without_starting_or_resuming() {
    let mut player = Player::start("talk.mp4", &["--video"]);
    let session = player.setup();
    player.send(&format!(
        "TEARDOWN @ RTSP/1.0\r\nCSeq: 4\r\nSession: {session}\r\n\r\n"
    ));
    let bytes = player.next();
    assert_eq!(
        response(&bytes, "4").headers.single("Connection"),
        Ok(Some("close"))
    );
    player.finish(None);

    for (clip, codec, kind) in [("talk.mp4", "--aac", 97), ("talk.opus", "--opus", 111)] {
        let mut player = Player::start(clip, &[codec, "--include-trimmed"]);
        let session = player.setup();
        player.send(&format!(
            "PLAY @ RTSP/1.0\r\nCSeq: 4\r\nSession: {session}\r\n\r\n"
        ));
        response(&player.next(), "4");
        let bytes = player.next();
        let (Item::Frame(frame), []) = Item::parse(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!(frame.channel, 4);
        let packet = Packet::decode(frame.data).unwrap();
        assert_eq!(packet.header.payload_type, kind);
        if kind == 97 {
            assert_ne!(AacHbr::read_single(&packet, 97).unwrap().bytes(), [0_u8; 0]);
        }
        player.send(&format!(
            "PAUSE @ RTSP/1.0\r\nCSeq: 5\r\nSession: {session}\r\n\r\n\
             TEARDOWN @ RTSP/1.0\r\nCSeq: 6\r\nSession: {session}\r\n\r\n"
        ));
        loop {
            let bytes = player.next();
            if bytes[0] != b'$' {
                response(&bytes, "5");
                break;
            }
        }
        response(&player.next(), "6");
        player.finish(None);
    }
}

#[test]
fn a_wrong_channel_or_incomplete_message_ends_the_connection() {
    for (input, text) in [
        (&b"$\x04\x00\x01x"[..], "unexpected interleaved channel"),
        (b"GET_PARAMETER rtsp://", "incomplete RTSP item"),
    ] {
        let mut player = Player::start("talk.mp4", &["--video"]);
        player.setup();
        player.socket.write_all(input).unwrap();
        player.socket.shutdown(std::net::Shutdown::Write).unwrap();
        player.finish(Some(text));
    }
}

#[test]
fn rtp_info_starts_at_the_first_presentation_even_if_sent_later() {
    let dir = folder(&["talk.mp4"]);
    let path = dir.path().join("talk.mp4");
    let mut bytes = std::fs::read(&path).unwrap();
    let ctts = bytes.windows(4).position(|w| w == b"ctts").unwrap();

    // Exchange the first and third PTS while preserving their durations.
    // Decode order now starts at PTS 3003, 4004, 2002 at 30 kHz.
    for (offset, before, after) in [(16, 2002_u32, 3003_u32), (32, 1001, 0)] {
        let entry = &mut bytes[ctts + offset..ctts + offset + 4];
        assert_eq!(entry, before.to_be_bytes());
        entry.copy_from_slice(&after.to_be_bytes());
    }
    std::fs::write(&path, bytes).unwrap();
    let mut player = Player::start(path.to_str().unwrap(), &["--video"]);
    let session = player.setup();
    player.send(&format!(
        "PLAY @ RTSP/1.0\r\nCSeq: 4\r\nSession: {session}\r\n\r\n"
    ));
    let reply = player.next();
    let info = response(&reply, "4")
        .headers
        .single("RTP-Info")
        .unwrap()
        .unwrap();
    let bytes = player.next();
    let (Item::Frame(frame), []) = Item::parse(&bytes).unwrap() else {
        panic!()
    };
    let first = Packet::decode(frame.data).unwrap().header;
    assert_eq!(
        info,
        format!(
            "url={}trackID=0;seq={};rtptime={}",
            player.url,
            first.sequence,
            first.timestamp.wrapping_sub(3003)
        )
    );
    player.send(&format!(
        "TEARDOWN @ RTSP/1.0\r\nCSeq: 5\r\nSession: {session}\r\n\r\n"
    ));
    loop {
        let bytes = player.next();
        if bytes[0] != b'$' {
            response(&bytes, "5");
            break;
        }
    }
    player.finish(None);
}
