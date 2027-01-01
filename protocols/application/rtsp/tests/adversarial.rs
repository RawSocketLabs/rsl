//! Size limits and malformed control messages.

use rtsp::{Decoder, Error, Item, Line, MAX_BODY, MAX_HEAD, Method, Version};

const OPTIONS: Line<'static> = Line::Request {
    method: Method::Options,
    target: "*",
};

fn reject(bytes: &[u8], error: Error) {
    assert_eq!(Item::parse(bytes).unwrap_err(), error);
    let mut decoder = Decoder::new();
    let mut input = bytes;
    assert_eq!(decoder.feed(&mut input).unwrap_err(), error);
    let mut decoder = Decoder::new();
    for (index, mut chunk) in bytes.chunks(1).enumerate() {
        match decoder.feed(&mut chunk) {
            Ok(None) => (),
            Err(found) => {
                assert_eq!(error, found, "byte {index}");
                return;
            }
            Ok(Some(_)) => panic!("unexpected complete item"),
        }
    }
    panic!("incomplete item instead of error");
}

#[test]
fn framing_must_have_a_single_length() {
    for field in [
        "Content-Length: 0\r\ncontent-length: 0",
        "Content-Length: 2\r\nCONTENT-LENGTH: 3",
        "Content-Length: -1",
        "Content-Length: +5",
        "Content-Length: 1 0",
        "Content-Length: ",
        "Transfer-Encoding: chunked",
    ] {
        reject(
            format!("PLAY * RTSP/1.0\r\n{field}\r\n\r\n").as_bytes(),
            Error::Length,
        );
    }
    for field in ["1048577", "999999999999999999999999999999999999"] {
        reject(
            format!("RTSP/2.0 200 OK\r\nContent-Length: {field}\r\n\r\n").as_bytes(),
            Error::BodyTooLong,
        );
    }
}

#[test]
fn invalid_lines_do_not_create_invisible_fields() {
    for line in [
        "OPTIONS  RTSP/1.0",
        "PLAY * HTTP/1.1",
        "OPTIONS * RTSP/1.0 ",
        "GET/\t * RTSP/1.0",
        "PLAY * RTSP/1.",
        "RTSP/2.0 20 OK",
        "RTSP/1.0 0000 OK",
        "RTSP/1.0 200 a\nb",
        "PLAY *\0 RTSP/1.0",
    ] {
        reject(format!("{line}\r\n\r\n").as_bytes(), Error::StartLine);
    }
    for field in [
        "\tmore",
        "Without-Colon",
        " Space: 1",
        "X: a\nY: b",
        "X: a\rY: b",
        "Y: a\u{7f}",
    ] {
        reject(
            format!("OPTIONS * RTSP/1.0\r\n{field}\r\n\r\n").as_bytes(),
            Error::Header,
        );
    }
    reject(b"OPTIONS * RTSP/1.0\r\nX: \xff\r\n\r\n", Error::Header);
}

#[test]
fn the_exact_limits_apply_even_if_the_next_item_has_already_arrived() {
    let prefix = "OPTIONS * RTSP/2.0\r\nX: ";
    let mut bytes = prefix.as_bytes().to_vec();
    bytes.resize(MAX_HEAD - 4, b'x');
    bytes.extend_from_slice(b"\r\n\r\n$");
    let (_, rest) = Item::parse(&bytes).unwrap();
    assert_eq!(rest, b"$");
    let mut input = bytes.as_slice();
    assert!(Decoder::new().feed(&mut input).unwrap().is_some());
    assert_eq!(input, b"$");
    bytes.insert(prefix.len(), b'x');
    reject(&bytes, Error::HeadTooLong);

    let mut body = vec![0xff; MAX_BODY];
    let wire = OPTIONS.encode(Version::V2, &[], &body).unwrap();
    let mut input = wire.as_slice();
    let mut decoder = Decoder::new();
    let Some(Item::Message(msg)) = decoder.feed(&mut input).unwrap() else {
        panic!()
    };
    assert_eq!(input, []);
    assert_eq!(msg.body, body);
    body.push(0);
    assert_eq!(
        OPTIONS.encode(Version::V2, &[], &body),
        Err(Error::BodyTooLong)
    );
}

#[test]
fn writers_own_message_boundaries() {
    for (name, value) in [("X", "v\r\nX: next"), ("n:bad", "test"), ("x", "bad\0")] {
        assert_eq!(
            OPTIONS.encode(Version::V1, &[(name, value)], &[]),
            Err(Error::Header)
        );
    }
    for name in ["Content-Length", "transfer-encoding"] {
        assert_eq!(
            OPTIONS.encode(Version::V1, &[(name, "1")], b"Z"),
            Err(Error::Length)
        );
    }
    for line in [
        Line::Request {
            method: Method::Other("$bad"),
            target: "*",
        },
        Line::Response {
            status: 200,
            reason: "OK\r\nX: next",
        },
        Line::Request {
            method: Method::Play,
            target: "* RTSP/2.0",
        },
    ] {
        assert_eq!(line.encode(Version::V1, &[], &[]), Err(Error::StartLine));
    }
    assert_eq!(
        OPTIONS.encode(Version::Other("RTSP/3.x"), &[], &[]),
        Err(Error::StartLine)
    );
    assert_eq!(
        OPTIONS.encode(Version::V1, &[("X", &"x".repeat(MAX_HEAD))], &[]),
        Err(Error::HeadTooLong)
    );
}
