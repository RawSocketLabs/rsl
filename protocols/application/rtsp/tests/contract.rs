//! Exact message boundaries independent of read size.

use rtsp::{Decoder, Error, Frame, Item, Line, Method, Version};

const REQUEST: &[u8] = b"SETUP rtsp://example.org/show/track1 RTSP/1.0\r\n\
CSeq: 0042\r\nTransport: RTP/AVP/TCP;unicast;interleaved=4-5\r\n\r\n";
const REPLY: &[u8] = b"RTSP/2.0 200 OK\r\nCSeq: 1\r\nContent-Type: application/octet-stream\r\n\
Content-Length: 8\r\n\r\n\0$\r\n\r\n\xff!";
const PACKET: &[u8] = b"$\x05\x00\x08\x80\xc9\x00\x01\x00\x00\x00\x01";

//~ models rfc2326#10.4
#[test]
fn setup_preserves_the_target_and_field_spelling() {
    let (Item::Message(msg), rest) = Item::parse(REQUEST).unwrap() else {
        panic!()
    };
    assert_eq!(rest, []);
    assert_eq!(msg.version, Version::V1);
    assert_eq!(
        msg.line,
        Line::Request {
            method: Method::Setup,
            target: "rtsp://example.org/show/track1"
        }
    );
    assert_eq!(msg.headers.single("CSEQ"), Ok(Some("0042")));
    assert_eq!(msg.headers.single("Session"), Ok(None));
    assert_eq!(
        msg.headers.single("transport").unwrap(),
        Some("RTP/AVP/TCP;unicast;interleaved=4-5")
    );
    assert_eq!(msg.body, []);
}

//~ models rfc7826#5.4
#[test]
fn a_body_is_an_octet_string() {
    let line = Line::Response {
        status: 200,
        reason: "OK",
    };
    let body = &REPLY[REPLY.len() - 8..];
    let fields = [("CSeq", "1"), ("Content-Type", "application/octet-stream")];
    assert_eq!(line.encode(Version::V2, &fields, body).unwrap(), REPLY);
    let (Item::Message(reply), rest) = Item::parse(REPLY).unwrap() else {
        panic!()
    };
    assert_eq!(rest, []);
    assert_eq!(reply.line, line);
    assert_eq!(reply.body, body);
    assert_eq!(reply.headers.iter().last(), Some(("Content-Length", "8")));
}

//~ models rfc7826#14
#[test]
fn packets_have_no_trailing_delimiter() {
    let input = [PACKET, REQUEST].concat();
    let (Item::Frame(frame), tail) = Item::parse(&input).unwrap() else {
        panic!()
    };
    assert_eq!(
        frame,
        Frame {
            channel: 5,
            data: &PACKET[4..]
        }
    );
    assert_eq!(frame.prefix().unwrap(), PACKET[..4]);
    assert_eq!(tail, REQUEST);
    let mut data = vec![42; 65_535];
    assert_eq!(
        Frame {
            channel: 255,
            data: &data
        }
        .prefix(),
        Ok([b'$', 255, 255, 255])
    );
    data.push(0);
    assert_eq!(
        Frame {
            channel: 0,
            data: &data
        }
        .prefix(),
        Err(Error::FrameTooLong)
    );
}

//~ models rfc2326#4.4
#[test]
fn a_bodyless_v1_response_cannot_consume_the_next_item() {
    for code in [100, 199, 204, 304] {
        let head = format!("RTSP/1.0 {code} Status\r\nContent-Length: 400\r\n\r\n");
        let wire = [head.as_bytes(), PACKET].concat();
        let (Item::Message(msg), rest) = Item::parse(&wire).unwrap() else {
            panic!()
        };
        assert_eq!(msg.body, []);
        assert_eq!(rest, PACKET);
        assert_eq!(
            msg.line.encode(Version::V1, &[], b"abc"),
            Err(Error::Length)
        );
    }
}

#[test]
fn unknown_tokens_and_repeated_fields_stay_visible() {
    let wire = b"look * RTSP/3.7\r\nx :\ta\t\r\nX: b\r\n\r\n";
    let (Item::Message(msg), _) = Item::parse(wire).unwrap() else {
        panic!()
    };
    assert_eq!(msg.version, Version::Other("RTSP/3.7"));
    assert_eq!(
        msg.line,
        Line::Request {
            method: Method::Other("look"),
            target: "*"
        }
    );
    assert_eq!(msg.headers.single("X"), Err(Error::Header));
    assert_eq!(
        msg.headers.iter().collect::<Vec<_>>(),
        [("x", "a"), ("X", "b")]
    );
    assert_eq!(msg.headers.as_str(), "x :\ta\t\r\nX: b\r\n");
}

fn check_chunks(chunks: impl IntoIterator<Item = impl AsRef<[u8]>>) {
    let mut decoder = Decoder::new();
    let mut expected = [REQUEST, REPLY, PACKET, REQUEST].into_iter();
    for chunk in chunks {
        let mut bytes = chunk.as_ref();
        while let Some(item) = decoder.feed(&mut bytes).unwrap() {
            assert_eq!(item, Item::parse(expected.next().unwrap()).unwrap().0);
        }
        assert_eq!(bytes, []);
    }
    assert!(decoder.is_empty());
    assert_eq!(expected.next(), None);
}

//~ models rfc7826#5.1
#[test]
fn every_split_of_a_pipeline_including_crlf_and_binary_data() {
    let input = [
        b"\r\n\r\n".as_slice(),
        REQUEST,
        REPLY,
        PACKET,
        b"\r\n",
        REQUEST,
    ]
    .concat();
    for split in 0..=input.len() {
        check_chunks([&input[..split], &input[split..]]);
    }
    check_chunks(input.chunks(1));
    for bytes in [REQUEST, REPLY, PACKET] {
        for end in 1..bytes.len() {
            let mut part = &bytes[..end];
            assert_eq!(Item::parse(part), Err(Error::Incomplete));
            let mut decoder = Decoder::new();
            assert_eq!(decoder.feed(&mut part), Ok(None));
            assert!(!decoder.is_empty());
        }
    }
}

//~ models rfc2326#3.1
//~ models rfc7826#4.1
#[test]
fn numeric_version_controls_whether_a_length_can_hide_a_frame() {
    for token in ["RTSP/01.00", "rtsp/1.0", "rTsP/001.000"] {
        for length in ["12", "4294967296", "9999999999999999999999999999"] {
            let head = format!("{token} 304 Not Modified\r\nContent-Length: {length}\r\n\r\n");
            let bytes = [head.as_bytes(), PACKET].concat();
            let (Item::Message(msg), rest) = Item::parse(&bytes).unwrap() else {
                panic!()
            };
            assert_eq!(msg.version, Version::V1);
            assert_eq!(msg.body, []);
            assert_eq!(rest, PACKET);
            let mut input = bytes.as_slice();
            let mut decoder = Decoder::new();
            assert_eq!(decoder.feed(&mut input), Ok(Some(Item::Message(msg))));
            assert_eq!(input, PACKET);
        }
    }
    let (Item::Message(reply), rest) =
        Item::parse(b"rTSp/02.0 304 Status\r\nContent-Length: 1\r\n\r\nA$").unwrap()
    else {
        panic!()
    };
    assert_eq!(reply.version, Version::V2);
    assert_eq!(reply.body, b"A");
    assert_eq!(rest, b"$");
    let (Item::Message(msg), _) = Item::parse(b"OPTIONS * rtsp/0012.03\r\n\r\n").unwrap() else {
        panic!()
    };
    assert_eq!(msg.version, Version::Other("rtsp/0012.03"));
    assert!(
        msg.line
            .encode(msg.version, &[], &[])
            .unwrap()
            .starts_with(b"OPTIONS * RTSP/12.3\r\n")
    );
}

#[test]
fn v2_output_obeys_status_specific_body_and_reason_rules() {
    let line = Line::Response {
        status: 200,
        reason: "",
    };
    assert_eq!(line.encode(Version::V2, &[], &[]), Err(Error::StartLine));
    assert!(line.encode(Version::V1, &[], &[]).is_ok());
    for status in [301, 302, 304] {
        let reply = Line::Response {
            status,
            reason: "Status",
        };
        assert_eq!(reply.encode(Version::V2, &[], b"z"), Err(Error::Length));
        assert!(reply.encode(Version::V2, &[], &[]).is_ok());
    }
}
