//! Control decisions for one track, without sockets or timers.

use core::time::Duration;
use rtsp::{Channels, Error, Item, Line, Message, Method, Playback, Position, State, Version};

const BASE: &str = "rtsp://example.org:8554/media/";
const MEDIA: &str = "rtsp://example.org:8554/media/trackID=0";
const SDP: &[u8] = b"v=0\r\na=control:*\r\nm=video 0 RTP/AVP 96\r\na=control:trackID=0\r\n";
const ID: &str = "00000000000000000000000000000007";
const START: Position = Position {
    elapsed: Duration::ZERO,
    sequence: u16::MAX,
    timestamp: 42,
};
const SETUP: (&str, &str) = ("Transport", "RTP/AVP/TCP;unicast;interleaved=4-9");
const SESSION: (&str, &str) = ("Session", ID);

fn service() -> Playback<'static> {
    Playback::new(BASE, SDP, Duration::from_millis(2002), 7, 0x1234_abcd).unwrap()
}

fn message(bytes: &[u8]) -> Message<'_> {
    let (Item::Message(msg), rest) = Item::parse(bytes).unwrap() else {
        panic!()
    };
    assert_eq!(rest, []);
    msg
}

fn exchange(
    play: &mut Playback<'_>,
    method: Method<'_>,
    target: &str,
    fields: &[(&str, &str)],
    position: Position,
    status: u16,
) -> Vec<u8> {
    let mut headers = vec![("CSeq", "00007")];
    headers.extend_from_slice(fields);
    let wire = Line::Request { method, target }
        .encode(Version::V1, &headers, &[])
        .unwrap();
    let before = (play.state(), play.channels());
    let reply = play.respond(message(&wire), position).unwrap();
    let result = message(&reply);
    assert_eq!(result.version, Version::V1);
    assert_eq!(result.headers.single("cseq"), Ok(Some("00007")));
    assert!(
        matches!(result.line,Line::Response{status:actual,..} if actual==status),
        "{result:?}"
    );
    if status >= 400 {
        assert_eq!(before, (play.state(), play.channels()));
    }
    reply
}

fn setup(play: &mut Playback<'_>) {
    let bytes = exchange(play, Method::Setup, MEDIA, &[SETUP], START, 200);
    let reply = message(&bytes);
    assert_eq!(reply.headers.single("Session"), Ok(Some(ID)));
    assert_eq!(
        reply.headers.single("Transport"),
        Ok(Some(
            "RTP/AVP/TCP;unicast;interleaved=4-9;ssrc=1234ABCD;mode=\"PLAY\""
        ))
    );
    assert_eq!(
        play.channels(),
        Some(Channels {
            media: 4,
            control: 9
        })
    );
    assert_eq!(play.state(), State::Ready);
}

//~ models rfc2326#10.5
//~ models rfc2326#10.6
#[test]
fn describe_setup_play_pause_resume_and_teardown() {
    let mut play = service();
    let reply = exchange(&mut play, Method::Options, "*", &[], START, 200);
    assert!(
        message(&reply)
            .headers
            .single("Public")
            .unwrap()
            .unwrap()
            .contains("PAUSE")
    );
    let reply = exchange(
        &mut play,
        Method::Describe,
        BASE.trim_end_matches('/'),
        &[("Accept", "application/sdp")],
        START,
        200,
    );
    assert_eq!(
        message(&reply).headers.single("Content-Base"),
        Ok(Some(BASE))
    );
    assert_eq!(message(&reply).body, SDP);
    assert_eq!(play.state(), State::Idle);
    setup(&mut play);
    let reply = exchange(
        &mut play,
        Method::Play,
        BASE,
        &[SESSION, ("Range", "npt=0.000-")],
        START,
        200,
    );
    assert_eq!(
        message(&reply).headers.single("Range"),
        Ok(Some("npt=0-2.002"))
    );
    assert_eq!(
        message(&reply).headers.single("RTP-Info"),
        Ok(Some(
            "url=rtsp://example.org:8554/media/trackID=0;seq=65535;rtptime=42"
        ))
    );
    assert_eq!(play.state(), State::Playing);
    let next = Position {
        elapsed: Duration::from_nanos(12_345_678),
        sequence: 0,
        timestamp: 1153,
    };
    exchange(&mut play, Method::Pause, BASE, &[SESSION], next, 200);
    assert_eq!(play.state(), State::Paused);
    for method in [Method::GetParameter, Method::SetParameter, Method::Options] {
        exchange(&mut play, method, BASE, &[SESSION], next, 200);
        assert_eq!(play.state(), State::Paused);
    }
    let reply = exchange(&mut play, Method::Play, BASE, &[SESSION], next, 200);
    assert_eq!(
        message(&reply).headers.single("Range"),
        Ok(Some("npt=0.012345678-2.002"))
    );
    assert_eq!(
        message(&reply).headers.single("RTP-Info"),
        Ok(Some(
            "url=rtsp://example.org:8554/media/trackID=0;seq=0;rtptime=1153"
        ))
    );
    assert_eq!(play.state(), State::Playing);
    let reply = exchange(&mut play, Method::Teardown, BASE, &[SESSION], next, 200);
    assert_eq!(message(&reply).headers.single("Session"), Ok(None));
    assert_eq!(play.state(), State::Closed);
    assert_eq!(play.channels(), None);
    let request = message(b"OPTIONS * RTSP/1.0\r\nCSeq: 8\r\n\r\n");
    assert_eq!(play.respond(request, next), Err(Error::Closed));
}

//~ models rfc2326#12.39
#[test]
fn choose_the_first_usable_unicast_transport_without_redirecting() {
    let mut play = service();
    let tcp = "RTP/AVP/TCP;unicast";
    for details in [
        "interleaved=256",
        "interleaved=0000-0001",
        "interleaved=255",
        "interleaved=0-0",
        "interleaved=0-1;interleaved=2-3",
        "interleaved=0-1;multicast",
        "interleaved=0-1;destination=elsewhere",
        "interleaved=0-1;mode=RECORD",
        "interleaved=3-5;mode=\"PLAY,RECORD\"",
        "mode=\"RECORD,RTP/AVP/TCP;unicast;interleaved=1-2,RECORD\"",
    ] {
        let transport = format!("{tcp};{details}");
        exchange(
            &mut play,
            Method::Setup,
            MEDIA,
            &[("Transport", &transport)],
            START,
            461,
        );
    }
    for field in [
        "RTP/AVP;unicast;client_port=2000-2001",
        "RTP/AVP/TCP;multicast;interleaved=4-5",
        "RTP/AVP/TCP;unicast",
    ] {
        exchange(
            &mut play,
            Method::Setup,
            MEDIA,
            &[("Transport", field)],
            START,
            461,
        );
    }
    let first = ("Transport", "RTP/AVP;unicast;client_port=6000-6001");
    let second = (
        "transport",
        "RTP/AVP;multicast, RTP/AVP/TCP;unicast;mode=\"PLAY\";interleaved=254;append",
    );
    exchange(
        &mut play,
        Method::Setup,
        MEDIA,
        &[first, second, SETUP],
        START,
        200,
    );
    assert_eq!(
        play.channels(),
        Some(Channels {
            media: 254,
            control: 255
        })
    );
    exchange(
        &mut play,
        Method::Setup,
        MEDIA,
        &[SESSION, SETUP],
        START,
        200,
    );
    assert_eq!(
        play.channels(),
        Some(Channels {
            media: 4,
            control: 9
        })
    );
}

#[test]
fn the_request_must_name_the_right_session_and_presentation() {
    let mut play = service();
    exchange(&mut play, Method::Setup, BASE, &[SETUP], START, 459);
    exchange(
        &mut play,
        Method::Setup,
        MEDIA,
        &[SESSION, SETUP],
        START,
        454,
    );
    exchange(&mut play, Method::Play, BASE, &[SESSION], START, 454);
    exchange(&mut play, Method::Other("PRIVATE"), BASE, &[], START, 501);
    exchange(&mut play, Method::Record, BASE, &[], START, 501);
    let announce = Line::Request {
        method: Method::Announce,
        target: BASE,
    }
    .encode(
        Version::V1,
        &[("CSeq", "9"), ("Content-Type", "application/sdp")],
        SDP,
    )
    .unwrap();
    let reply = play.respond(message(&announce), START).unwrap();
    assert!(matches!(
        message(&reply).line,
        Line::Response { status: 501, .. }
    ));
    setup(&mut play);
    let reply = exchange(&mut play, Method::Pause, BASE, &[SESSION], START, 455);
    let allows_setup = |reply: &[u8]| {
        message(reply)
            .headers
            .single("Allow")
            .unwrap()
            .unwrap()
            .split(", ")
            .any(|s| s == "SETUP")
    };
    assert!(!allows_setup(&reply));
    let reply = exchange(&mut play, Method::Pause, MEDIA, &[SESSION], START, 455);
    assert!(allows_setup(&reply));
    exchange(&mut play, Method::Play, BASE, &[], START, 454);
    exchange(
        &mut play,
        Method::Play,
        BASE,
        &[("Session", "unknown")],
        START,
        454,
    );
    exchange(
        &mut play,
        Method::Play,
        BASE,
        &[SESSION, SESSION],
        START,
        400,
    );
    exchange(
        &mut play,
        Method::Play,
        "rtsp://example.org:8554/elsewhere/",
        &[SESSION],
        START,
        404,
    );
}

#[test]
fn unsupported_operations_leave_the_session_at_the_same_packet() {
    let mut play = service();
    setup(&mut play);
    exchange(&mut play, Method::Pause, BASE, &[SESSION], START, 455);
    exchange(
        &mut play,
        Method::Play,
        BASE,
        &[SESSION, ("Scale", "-1")],
        START,
        456,
    );
    for (range, code) in [
        ("npt=0-1", 456),
        ("npt=2-", 456),
        ("npt=0.01-", 456),
        ("npt=0.00000000001-", 456),
        ("npt=now-", 456),
        ("npt=0-;time=soon", 456),
        ("npt=-", 457),
        ("npt=0-2.00200000001", 457),
        ("npt=2.002-", 457),
        ("npt=2.0019999999-", 456),
        ("npt=1.00000000001-1.000000000010", 457),
        ("npt=1.00000000001-1.0000000000101", 456),
        ("npt=1-0.5", 457),
        ("npt=00:60:0-", 457),
        ("npt=0:00:000-", 457),
        ("npt=0:0:60-", 457),
        ("npt=18446744073709551616:00:00-", 457),
    ] {
        exchange(
            &mut play,
            Method::Play,
            BASE,
            &[SESSION, ("Range", range)],
            START,
            code,
        );
    }
    exchange(
        &mut play,
        Method::Play,
        BASE,
        &[SESSION, ("Range", "smpte=0-")],
        START,
        501,
    );
    exchange(
        &mut play,
        Method::Play,
        BASE,
        &[SESSION, ("Range", "npt=0:00:00-"), ("Speed", "1.0")],
        START,
        200,
    );
    exchange(&mut play, Method::Play, BASE, &[SESSION], START, 200);
    exchange(
        &mut play,
        Method::Play,
        BASE,
        &[SESSION, ("Range", "npt=0-")],
        START,
        456,
    );
    exchange(
        &mut play,
        Method::Setup,
        MEDIA,
        &[SESSION, SETUP],
        START,
        455,
    );
    exchange(
        &mut play,
        Method::Pause,
        BASE,
        &[SESSION, ("Range", "npt=0")],
        START,
        456,
    );
    assert_eq!(play.state(), State::Playing);
}

#[test]
fn a_player_can_echo_the_whole_presentation_but_cannot_rewind() {
    let mut play = service();
    setup(&mut play);
    let request = [SESSION, ("Range", "npt=0-2.002000000")];
    exchange(&mut play, Method::Play, BASE, &request, START, 200);
    exchange(&mut play, Method::Play, BASE, &request, START, 456);
    exchange(&mut play, Method::Pause, BASE, &[SESSION], START, 200);
    exchange(&mut play, Method::Play, BASE, &request, START, 456);
}

#[test]
fn play_from_zero_and_echo_scale_and_timestamp() {
    for zero in ["00:00:00.000", "0:0:0", "000:00:0.0", "00.00", "0."] {
        let mut play = service();
        let stamp = ("Timestamp", "0000123.450");
        let reply = exchange(&mut play, Method::Options, "*", &[stamp], START, 200);
        assert_eq!(message(&reply).headers.single(stamp.0), Ok(Some(stamp.1)));
        setup(&mut play);
        let range = format!("npt={zero}-");
        let reply = exchange(
            &mut play,
            Method::Play,
            BASE,
            &[SESSION, ("Range", &range), ("Scale", "01.0"), stamp],
            START,
            200,
        );
        assert_eq!(message(&reply).headers.single("Scale"), Ok(Some("1")));
        assert_eq!(message(&reply).headers.single(stamp.0), Ok(Some(stamp.1)));
    }
}

#[test]
fn request_requirements_and_response_framing() {
    let mut play = service();
    let require = [("Require", "av-example"), ("Proxy-Require", "extra, test")];
    let reply = exchange(&mut play, Method::Setup, MEDIA, &require, START, 551);
    assert_eq!(
        message(&reply).headers.single("Unsupported"),
        Ok(Some("av-example, extra, test"))
    );
    for accept in [
        "application/xml",
        "*/*, application/sdp;q=0.000",
        "application/sdp;level=2",
        r#"text/plain;param="foo, application/sdp, bar""#,
    ] {
        exchange(
            &mut play,
            Method::Describe,
            BASE,
            &[("Accept", accept)],
            START,
            406,
        );
    }
    for accept in [
        "application/*;q=0.7",
        "application/sdp;level=2, */*;q=0.5",
        "application/sdp;q=1;ext",
    ] {
        exchange(
            &mut play,
            Method::Describe,
            BASE,
            &[("Accept", accept)],
            START,
            200,
        );
    }
    let input = b"OPTIONS * RTSP/2.0\r\nCSeq: 9\r\n\r\n";
    let reply = play.respond(message(input), START).unwrap();
    assert!(reply.starts_with(b"RTSP/1.0 505 "));
    for fields in ["", "CSeq: one\r\n", "CSeq: 5\r\ncseq: 5\r\n"] {
        let input = format!("OPTIONS * RTSP/1.0\r\n{fields}\r\n");
        let reply = play.respond(message(input.as_bytes()), START).unwrap();
        assert!(reply.starts_with(b"RTSP/1.0 400 "));
    }
    let reply = exchange(
        &mut play,
        Method::Options,
        "*",
        &[("Connection", "close")],
        START,
        200,
    );
    assert_eq!(
        message(&reply).headers.single("Connection"),
        Ok(Some("close"))
    );
    assert_eq!(play.state(), State::Closed);
}
