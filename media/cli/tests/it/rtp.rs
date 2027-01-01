//! Real loopback delivery, preview and refusals before reading a pipe.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, UdpSocket};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use media::rtp::{H264Assembler, Mp2t, Packet};

use super::{folder, pipe, rejected_before_reading, rmedia, run, run_in};

/// Hold both ports throughout the test. The OS chooses the candidates.
fn ports() -> (UdpSocket, UdpSocket) {
    for _ in 0..128 {
        let media = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = media.local_addr().unwrap().port();
        if port.is_multiple_of(2)
            && let Ok(control) = UdpSocket::bind((Ipv4Addr::LOCALHOST, port + 1))
        {
            media.set_nonblocking(true).unwrap();
            control.set_nonblocking(true).unwrap();
            return (media, control);
        }
    }
    panic!("no adjacent UDP ports available")
}

fn receive(socket: &UdpSocket) -> Option<Vec<u8>> {
    let mut bytes = [0; 1500];
    match socket.recv(&mut bytes) {
        Ok(n) => Some(bytes[..n].to_vec()),
        Err(error) if error.kind() == ErrorKind::WouldBlock => None,
        Err(error) => panic!("{error}"),
    }
}

/// A stuck sender must not keep this test process alive indefinitely.
/// Both outputs here are short text summaries of one track.
fn with_watchdog(args: &[&str]) -> (String, String, Option<i32>) {
    let mut child = rmedia(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(15) {
            child.kill().ok();
            let output = child.wait_with_output().unwrap();
            panic!("sender timed out for {args:?}: {output:?}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
        output.status.code(),
    )
}

#[test]
fn the_plan_is_silent_and_the_receiver_gets_the_same_transport_as_extract() {
    let (media, control) = ports();
    let destination = media.local_addr().unwrap().to_string();
    let args = [
        "rtp",
        "x264.mp4",
        &destination,
        "--video",
        "--datagram-bytes",
        "400",
    ];
    let preview = with_watchdog(&[args.as_slice(), &["--plan"]].concat());
    assert_eq!(preview.2, Some(0), "{preview:?}");
    assert!(preview.0.contains("up to 2 transport packets"));
    assert!(
        preview
            .0
            .contains(&control.local_addr().unwrap().to_string())
    );
    assert!(receive(&media).is_none());
    assert!(receive(&control).is_none());

    let actual = with_watchdog(&args);
    assert_eq!(actual, preview);
    let expected = rmedia(&["extract", "x264.mp4", "-", "--track", "0", "--as", "ts"])
        .output()
        .unwrap();
    assert!(expected.status.success());

    let mut bytes = Vec::new();
    let mut identity = None;
    let mut count = 0_u32;
    while let Some(data) = receive(&media) {
        assert!(data.len() <= 400);
        let packet = Packet::decode(&data).unwrap();
        let head = packet.header;
        let payload = Mp2t::read(&packet).unwrap();
        assert!(!payload.discontinuity);
        if let Some((ssrc, sequence)) = identity {
            assert_eq!((head.ssrc, head.sequence), (ssrc, sequence));
        }
        identity = Some((head.ssrc, head.sequence.wrapping_add(1)));
        bytes.extend_from_slice(payload.bytes());
        count += 1;
    }
    assert_eq!(bytes, expected.stdout);
    let source = identity.unwrap().0.to_be_bytes();

    let report = receive(&control).expect("even a short stream ends with SR, SDES and BYE");
    assert_eq!(report.len(), 64);
    assert_eq!(&report[..4], &[0x80, 200, 0, 6]);
    assert_eq!(&report[4..8], &source);
    assert_ne!(&report[8..16], &[0; 8]);
    assert_eq!(&report[20..24], &count.to_be_bytes());
    assert_eq!(
        &report[24..28],
        &u32::try_from(bytes.len()).unwrap().to_be_bytes()
    );
    assert_eq!(&report[28..32], &[0x81, 202, 0, 6]);
    assert_eq!(&report[32..36], &source);
    assert_eq!(&report[36..38], &[1, 16]);
    assert!(
        report[38..54]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(b))
    );
    assert_eq!(&report[54..60], &[0, 0, 0x81, 203, 0, 1]);
    assert_eq!(&report[60..64], &source);
    assert!(receive(&control).is_none());
}

#[test]
fn a_bad_destination_or_datagram_limit_leaves_stdin_unread() {
    let folder = folder(&[]);
    for address in [
        "0.0.0.0:5004",
        "[::]:5004",
        "239.0.0.5:5004",
        "[ff02::1]:5004",
        "255.255.255.255:5004",
        "[::ffff:224.1.2.3]:5004",
        "[::ffff:255.255.255.255]:5004",
    ] {
        rejected_before_reading(
            &folder,
            &["rtp", "-", address, "--video"],
            "error: RTP needs a unicast destination\n",
            2,
        );
    }
    for address in ["127.0.0.1:0", "[::1]:5005", "127.0.0.1:65535"] {
        rejected_before_reading(
            &folder,
            &["rtp", "-", address, "--track", "0"],
            "error: use an even RTP port from 2 through 65534\n",
            2,
        );
    }
    for limit in ["0", "14", "65508"] {
        rejected_before_reading(
            &folder,
            &[
                "rtp",
                "-",
                "[::1]:5004",
                "--video",
                "--h264",
                "--datagram-bytes",
                limit,
            ],
            "error: use --datagram-bytes from 15 through 65507\n",
            2,
        );
    }
    for limit in ["0", "13", "65508"] {
        rejected_before_reading(
            &folder,
            &[
                "rtp",
                "-",
                "[::1]:5004",
                "--opus",
                "--datagram-bytes",
                limit,
            ],
            "error: use --datagram-bytes from 14 through 65507\n",
            2,
        );
    }
    for limit in ["0", "16", "65508"] {
        rejected_before_reading(
            &folder,
            &["rtp", "-", "[::1]:5004", "--aac", "--datagram-bytes", limit],
            "error: use --datagram-bytes from 17 through 65507\n",
            2,
        );
    }
    for limit in ["0", "199", "65508"] {
        rejected_before_reading(
            &folder,
            &[
                "rtp",
                "-",
                "[::1]:5004",
                "--video",
                "--datagram-bytes",
                limit,
            ],
            "error: use --datagram-bytes from 200 through 65507\n",
            2,
        );
    }
}

#[test]
fn one_video_selection_is_required_and_network_requests_cannot_be_saved() {
    let args = ["rtp", "talk.mp4", "[::1]:65534", "--plan"];
    let preview = run(&[args.as_slice(), &["--track", "0"]].concat());
    assert_eq!(preview.2, Some(0), "{preview:?}");
    assert!(preview.0.contains("[::1]:65535"));
    for flags in [
        &[][..],
        &["--video", "--track", "0"],
        &["--video", "--json"],
    ] {
        assert_eq!(run(&[args.as_slice(), flags].concat()).2, Some(2));
    }
    assert_eq!(
        run(&[args.as_slice(), &["--track", "1"]].concat()).2,
        Some(1)
    );
}

#[test]
fn a_standalone_sdp_has_only_crlf_lines_and_names_the_receiving_endpoint() {
    for (destination, family, placeholder, sink) in [
        ("127.0.0.1:5004", "IP4", "10.0.0.1", "127.0.0.1"),
        ("[::ffff:127.0.0.1]:5004", "IP4", "10.0.0.1", "127.0.0.1"),
        ("[::1]:5004", "IP6", "fd00::1", "::1"),
    ] {
        let (out, err, code) = with_watchdog(&[
            "rtp",
            "talk.mp4",
            destination,
            "--track",
            "0",
            "--plan",
            "--sdp",
        ]);
        assert_eq!(code, Some(0), "{err}");
        assert_eq!(err, "");
        let id = out
            .strip_prefix("v=0\r\no=- ")
            .unwrap()
            .split_once(' ')
            .unwrap()
            .0;
        assert!(i64::try_from(id.parse::<u64>().unwrap()).is_ok());
        let expected = [
            "v=0",
            &format!("o=- {id} 0 IN {family} {placeholder}"),
            "s=rmedia MP2T",
            &format!("c=IN {family} {sink}"),
            "t=0 0",
            "m=video 5004 RTP/AVP 33",
            "b=RS:800",
            "b=RR:0",
            "a=rtpmap:33 MP2T/90000",
            "a=recvonly",
            "",
        ]
        .join("\r\n");
        assert_eq!(out, expected);
    }
}

#[test]
fn sdp_requires_preview_and_a_valid_plan_with_a_representable_address() {
    let args = ["rtp", "talk.mp4", "127.0.0.1:5004", "--video", "--sdp"];
    let refused = run(&args);
    assert_eq!(refused.2, Some(2));
    assert_eq!(refused.0, "");
    let invalid = run(&[
        "rtp",
        "talk.mp4",
        "[::1]:5004",
        "--track",
        "1",
        "--plan",
        "--sdp",
    ]);
    assert_eq!(invalid.2, Some(1));
    assert_eq!(invalid.0, "");
    rejected_before_reading(
        &folder(&[]),
        &["rtp", "-", "[fe80::1%2]:5004", "--video", "--plan", "--sdp"],
        "error: SDP cannot carry an IPv6 zone identifier\n",
        2,
    );
}

#[test]
fn direct_video_marks_complete_pictures_and_reports_payload_octets() {
    let (media, control) = ports();
    let destination = media.local_addr().unwrap().to_string();
    let args = [
        "rtp",
        "x264.mp4",
        &destination,
        "--track",
        "0",
        "--h264",
        "--datagram-bytes",
        "1200",
    ];
    let preview = with_watchdog(&[args.as_slice(), &["--plan"]].concat());
    assert_eq!(preview.2, Some(0), "{preview:?}");
    assert!(preview.0.contains("H264/90000  payload type 96"));
    assert!(preview.0.contains("24 pictures in 90000/90000 s"));
    assert!(preview.0.contains("starts decoding at 0/90000 s"));
    assert!(receive(&media).is_none());
    assert!(receive(&control).is_none());
    assert_eq!(with_watchdog(&args), preview);

    let mut receiver = H264Assembler::new(96, 1 << 20);
    let mut identity = None;
    let mut initial = None;
    let mut pictures = 0_u32;
    let mut packets = 0_u32;
    let mut octets = 0_u32;
    let mut kinds = Vec::new();
    while let Some(data) = receive(&media) {
        assert!(data.len() <= 1200);
        let packet = Packet::decode(&data).unwrap();
        let header = packet.header;
        if let Some((ssrc, sequence)) = identity {
            assert_eq!((header.ssrc, header.sequence), (ssrc, sequence));
        }
        identity = Some((header.ssrc, header.sequence.wrapping_add(1)));
        let start = *initial.get_or_insert(header.timestamp);
        assert_eq!(header.timestamp.wrapping_sub(start), 3750 * pictures);
        let mut units = receiver.push(&packet).unwrap();
        assert!(!units.interrupted());
        if let Some(unit) = units.next() {
            kinds.push(unit[0] & 31);
            assert_eq!(units.next(), None);
        } else {
            assert!(!header.marker);
        }
        if header.marker {
            assert_eq!(kinds[0], 9);
            if pictures == 0 {
                assert!(kinds.starts_with(&[9, 7, 8]));
                assert!(kinds.contains(&5));
            }
            assert!(kinds.iter().any(|k| matches!(k, 1 | 5)));
            kinds.clear();
            pictures += 1;
        }
        packets += 1;
        octets += u32::try_from(packet.payload.len()).unwrap();
    }
    assert_eq!(pictures, 24);
    assert_eq!(kinds, [0_u8; 0]);
    assert!(!receiver.reset());
    let report = receive(&control).unwrap();
    assert_eq!(report.len(), 64);
    assert_eq!(&report[4..8], &identity.unwrap().0.to_be_bytes());

    // The session starts 7500 ticks before the first PTS. The final
    // picture is due at 23/24 s, followed by a 50 ms drain before BYE.
    let zero = initial.unwrap().wrapping_sub(7500);
    let final_stamp = u32::from_be_bytes(report[16..20].try_into().unwrap());
    assert!(final_stamp.wrapping_sub(zero) >= 23 * 3750 + 4500);
    assert_eq!(&report[20..24], &packets.to_be_bytes());
    assert_eq!(&report[24..28], &octets.to_be_bytes());
    assert_eq!(&report[56..60], &[0x81, 203, 0, 1]);
    assert!(receive(&control).is_none());
}

#[test]
fn direct_sdp_selects_the_profile_from_the_chosen_video() {
    for (file, profile) in [("talk.mp4", "640015"), ("x264.mp4", "64000a")] {
        let (out, err, code) = with_watchdog(&[
            "rtp",
            file,
            "[::1]:5004",
            "--video",
            "--plan",
            "--h264",
            "--sdp",
            "--datagram-bytes",
            "15",
        ]);
        assert_eq!((err, code), (String::new(), Some(0)));
        assert!(out.starts_with("v=0\r\no=- "));
        let (_, description) = out.split_once(" IN IP6 fd00::1\r\n").unwrap();
        let expected = [
            "s=rmedia H264",
            "c=IN IP6 ::1",
            "t=0 0",
            "m=video 5004 RTP/AVP 96",
            "b=RS:800",
            "b=RR:0",
            "a=rtpmap:96 H264/90000",
            &format!("a=fmtp:96 packetization-mode=1;profile-level-id={profile}"),
            "a=recvonly",
            "",
        ]
        .join("\r\n");
        assert_eq!(description, expected);
    }
}

#[test]
fn opus_previews_both_trims_and_requires_consent_before_sending() {
    let (media, control) = ports();
    let destination = media.local_addr().unwrap().to_string();
    let args = ["rtp", "talk.opus", &destination, "--opus"];
    let preview = with_watchdog(&[args.as_slice(), &["--plan"]].concat());
    assert_eq!(preview.2, Some(0), "{preview:?}");
    assert!(preview.0.contains("80 bytes needed"));
    assert!(preview.0.contains("101 packets in 96960/48000 s"));
    let warning = "Ogg hides 312 leading and 648 trailing samples per channel";
    assert!(preview.0.contains(warning));
    assert!(preview.0.ends_with("sending requires --include-trimmed\n"));
    let refused = with_watchdog(&args);
    assert_eq!(refused.2, Some(2), "{refused:?}");
    assert!(refused.1.contains(warning) && refused.1.contains("--include-trimmed"));

    for flags in [
        &["--plan"][..],
        &["--plan", "--sdp"],
        &["--include-trimmed"],
    ] {
        let small = [args.as_slice(), &["--datagram-bytes", "79"], flags].concat();
        let error = with_watchdog(&small);
        assert_eq!(error.2, Some(2), "{error:?}");
        assert!(error.1.contains("--datagram-bytes 80"));
    }
    let description = with_watchdog(
        &[
            args.as_slice(),
            &["--track", "0", "--plan", "--sdp", "--datagram-bytes", "80"],
        ]
        .concat(),
    );
    assert_eq!(description.2, Some(0), "{description:?}");
    let expected = [
        &format!("m=audio {} RTP/AVP 111", media.local_addr().unwrap().port()),
        "b=RS:800",
        "b=RR:0",
        "a=rtpmap:111 opus/48000/2",
        "a=fmtp:111 sprop-stereo=0;stereo=0",
        "a=recvonly",
        "",
    ]
    .join("\r\n");
    assert!(description.0.ends_with(&expected), "{description:?}");
    let place = folder(&["talk.opus"]);
    let bytes = std::fs::read(place.path().join("talk.opus")).unwrap();
    let piped = pipe(
        &place,
        &["rtp", "-", &destination, "--opus", "--plan"],
        &bytes,
    );
    assert_eq!(piped.2, Some(0), "{piped:?}");
    assert_eq!(
        piped.0,
        preview.0.replace("talk.opus", "piped input").as_bytes()
    );
    assert!(receive(&media).is_none());
    assert!(receive(&control).is_none());
}

#[test]
fn audio_and_video_options_cannot_be_mixed() {
    let args = ["rtp", "talk.mp4", "[::1]:5004", "--plan"];
    let error = run(&[args.as_slice(), &["--include-trimmed"]].concat());
    assert_eq!(error.2, Some(2));
    assert!(
        error.1.contains("--opus") && error.1.contains("--aac") && !error.1.contains("--video"),
        "{error:?}"
    );
    for flags in [
        &["--opus", "--h264"][..],
        &["--opus", "--video"],
        &["--aac", "--video"],
        &["--aac", "--h264"],
        &["--aac", "--opus"],
        &["--aac", "--json"],
        &["--video", "--include-trimmed"],
        &["--track", "0", "--include-trimmed"],
        &["--track", "0", "--h264", "--include-trimmed"],
        &["--opus", "--json"],
    ] {
        assert_eq!(
            run(&[args.as_slice(), flags].concat()).2,
            Some(2),
            "{flags:?}"
        );
    }
    assert_eq!(run(&[args.as_slice(), &["--opus"]].concat()).2, Some(1));
    assert_eq!(
        run(&[
            "rtp",
            "talk.opus",
            "[::1]:5004",
            "--opus",
            "--track",
            "1",
            "--plan"
        ])
        .2,
        Some(1)
    );
}

#[test]
fn opus_keeps_the_encoded_packets_and_uses_the_48_khz_clock() {
    let place = folder(&["talk.flac"]);
    let made = run_in(
        &place,
        &[
            "convert",
            "talk.flac",
            "voice.opus",
            "--to",
            "0.06",
            "--bitrate",
            "48k",
        ],
    );
    assert_eq!(made.2, Some(0), "{made:?}");
    let path = place.path().join("voice.opus");
    let encoded = std::fs::read(&path).unwrap();

    // The encoder's two header pages, then four 20 ms packets on one page.
    assert_eq!(encoded.len(), 97 + 27 + 4 + 4 * 120);
    let (media, control) = ports();
    let destination = media.local_addr().unwrap().to_string();
    let args = [
        "rtp",
        path.to_str().unwrap(),
        &destination,
        "--opus",
        "--include-trimmed",
        "--datagram-bytes",
        "132",
    ];
    let preview = with_watchdog(&[args.as_slice(), &["--plan"]].concat());
    assert_eq!(preview.2, Some(0), "{preview:?}");
    assert!(preview.0.contains("sends those samples too"));
    assert_eq!(with_watchdog(&args), preview);

    let mut first = None;
    for (offset, payload) in (0_u16..).zip(encoded[97 + 27 + 4..].as_chunks::<120>().0) {
        let data = receive(&media).expect("one datagram per packet");
        let packet = Packet::decode(&data).unwrap();
        let head = packet.header;
        let start = first.get_or_insert(head);
        assert_eq!(head.ssrc, start.ssrc);
        assert_eq!(head.payload_type, 111);
        assert!(!head.marker);
        assert_eq!(head.sequence, start.sequence.wrapping_add(offset));
        assert_eq!(
            head.timestamp,
            start.timestamp.wrapping_add(u32::from(offset) * 960)
        );
        assert_eq!(packet.payload, payload);
    }
    assert!(receive(&media).is_none());
    let report = receive(&control).unwrap();
    let start = first.unwrap();
    assert_eq!(&report[4..8], &start.ssrc.to_be_bytes());
    let stamp = u32::from_be_bytes(report[16..20].try_into().unwrap());
    assert!(stamp.wrapping_sub(start.timestamp) >= 3 * 960 + 2400);
    assert_eq!(&report[20..24], &4_u32.to_be_bytes());
    assert_eq!(&report[24..28], &480_u32.to_be_bytes());
    assert_eq!(&report[56..60], &[0x81, 203, 0, 1]);
    assert!(receive(&control).is_none());
}

#[test]
fn aac_signals_the_original_setup_and_preflights_before_sending() {
    let (media, control) = ports();
    let destination = media.local_addr().unwrap().to_string();
    let args = ["rtp", "talk.mp4", &destination, "--aac"];
    let preview = with_watchdog(&[args.as_slice(), &["--plan"]].concat());
    assert_eq!(preview.2, Some(0), "{preview:?}");
    assert!(preview.0.contains("90 bytes needed"));
    assert!(preview.0.contains("95 packets in 97280/48000 s"));
    let warning = "MP4 hides 1024 leading and 256 trailing samples per channel";
    assert!(preview.0.contains(warning));
    assert!(preview.0.ends_with("sending requires --include-trimmed\n"));
    let refused = with_watchdog(&args);
    assert_eq!(refused.2, Some(2), "{refused:?}");
    assert!(refused.1.contains(warning) && refused.1.contains("--include-trimmed"));
    for flags in [
        &["--plan"][..],
        &["--plan", "--sdp"],
        &["--include-trimmed"],
    ] {
        let small = [args.as_slice(), &["--datagram-bytes", "89"], flags].concat();
        let error = with_watchdog(&small);
        assert_eq!(error.2, Some(2), "{error:?}");
        assert!(error.1.contains("--datagram-bytes 90"));
    }
    let sdp = with_watchdog(
        &[
            args.as_slice(),
            &["--track", "1", "--plan", "--sdp", "--datagram-bytes", "90"],
        ]
        .concat(),
    );
    assert_eq!(sdp.2, Some(0), "{sdp:?}");
    let expected = [
        &format!("m=audio {} RTP/AVP 97", media.local_addr().unwrap().port()),
        "b=RS:800",
        "b=RR:0",
        "a=rtpmap:97 MPEG4-GENERIC/48000/1",
        "a=fmtp:97 streamtype=5;profile-level-id=41;mode=AAC-hbr;config=118856E500;sizeLength=13;indexLength=3;indexDeltaLength=3;constantDuration=1024",
        "a=recvonly",
        "",
    ].join("\r\n");
    assert!(sdp.0.ends_with(&expected), "{sdp:?}");
    for (file, track) in [
        ("talk.mp4", "0"),
        ("talk.frag.mp4", "1"),
        ("talk.opus", "0"),
    ] {
        let failed = with_watchdog(&[
            "rtp",
            file,
            &destination,
            "--aac",
            "--track",
            track,
            "--include-trimmed",
        ]);
        assert_eq!(failed.2, Some(1), "{failed:?}");
        assert_eq!(failed.0, "");
    }
    let place = folder(&["talk.mp4"]);
    let bytes = std::fs::read(place.path().join("talk.mp4")).unwrap();
    let piped = pipe(
        &place,
        &["rtp", "-", &destination, "--aac", "--plan"],
        &bytes,
    );
    assert_eq!(piped.2, Some(0), "{piped:?}");
    assert_eq!(
        piped.0,
        preview.0.replace("talk.mp4", "piped input").as_bytes()
    );
    assert!(receive(&media).is_none());
    assert!(receive(&control).is_none());
}

#[test]
fn aac_udp_preserves_access_units_and_counts_both_au_headers_in_reports() {
    let (media, control) = ports();
    let destination = media.local_addr().unwrap().to_string();
    let args = [
        "rtp",
        "talk.mp4",
        &destination,
        "--aac",
        "--include-trimmed",
        "--datagram-bytes",
        "90",
    ];
    let preview = with_watchdog(&[args.as_slice(), &["--plan"]].concat());
    assert_eq!(preview.2, Some(0), "{preview:?}");
    assert!(preview.0.contains("sends those samples too"));
    assert_eq!(with_watchdog(&args), preview);

    let place = folder(&["talk.mp4"]);
    let path = place.path().join("talk.mp4");
    let bytes = std::fs::read(&path).unwrap();
    let source = media::open(path).unwrap();
    let media::Stored::Mp4(stored) = source.stored() else {
        panic!()
    };
    let frames = stored
        .samples
        .iter()
        .filter(|s| s.track == 1)
        .flat_map(|s| s.packets());
    let mut first = None;
    let mut octets = 0_u32;
    for (i, sample) in (0_u16..).zip(frames) {
        let data = receive(&media).unwrap();
        assert!(data.len() <= 90);
        let packet = Packet::decode(&data).unwrap();
        let head = packet.header;
        let start = first.get_or_insert(head);
        assert_eq!(head.ssrc, start.ssrc);
        assert_eq!(head.sequence, start.sequence.wrapping_add(i));
        assert_eq!(
            head.timestamp,
            start.timestamp.wrapping_add(u32::from(i) * 1024)
        );
        let frame = media::rtp::AacHbr::read_single(&packet, 97).unwrap();
        let pos = sample.payload.ranges().next().unwrap();
        let begin = usize::try_from(pos.start).unwrap();
        let end = usize::try_from(pos.end).unwrap();
        assert_eq!(frame.bytes(), &bytes[begin..end]);
        octets += u32::try_from(end - begin + 4).unwrap();
    }
    assert!(receive(&media).is_none());
    let report = std::iter::from_fn(|| receive(&control)).last().unwrap();
    let start = first.unwrap();
    assert_eq!(&report[4..8], &start.ssrc.to_be_bytes());
    let stamp = u32::from_be_bytes(report[16..20].try_into().unwrap());
    assert!(stamp.wrapping_sub(start.timestamp) >= 94 * 1024 + 2399);
    assert_eq!(&report[20..24], &95_u32.to_be_bytes());
    assert_eq!(&report[24..28], &octets.to_be_bytes());
    assert_eq!(&report[56..60], &[0x81, 203, 0, 1]);
}

#[test]
fn aac_sdp_tracks_the_configured_sample_rate_and_channels() {
    // Only inspect signaling. The playback check also sends independently
    // encoded stereo frames at this rate.
    let place = folder(&["talk.mp4"]);
    let mut bytes = std::fs::read(place.path().join("talk.mp4")).unwrap();
    let mut replace = |from: &[u8], to: &[u8]| {
        let mut matches = bytes
            .windows(from.len())
            .enumerate()
            .filter_map(|(i, piece)| (piece == from).then_some(i));
        let at = matches.next().unwrap();
        assert_eq!(matches.next(), None);
        bytes[at..at + from.len()].copy_from_slice(to);
    };
    replace(&[0x11, 0x88, 0x56, 0xe5, 0], &[0x12, 0x10, 0x56, 0xe5, 0]);
    replace(
        &[0, 0, 0xbb, 0x80, 0, 1, 0x7b, 0],
        &[0, 0, 0xac, 0x44, 0, 1, 0x7b, 0],
    );
    replace(
        &[0, 1, 0, 16, 0, 0, 0, 0, 0xbb, 0x80],
        &[0, 2, 0, 16, 0, 0, 0, 0, 0xac, 0x44],
    );
    let result = pipe(
        &place,
        &["rtp", "-", "[::1]:5004", "--aac", "--plan", "--sdp"],
        &bytes,
    );
    assert_eq!(result.2, Some(0), "{result:?}");
    let sdp = String::from_utf8(result.0).unwrap();
    assert!(sdp.contains("a=rtpmap:97 MPEG4-GENERIC/44100/2\r\n"));
    assert!(sdp.contains("config=121056E500;"));
}
