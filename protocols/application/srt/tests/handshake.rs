//! Handshake fields from an IPv4 and an IPv6 loopback session.
//! Socket IDs, initial sequence and cookie use fixed illustrative values.

use core::net::{Ipv4Addr, Ipv6Addr};

use srt::Error;
use srt::handshake::{CONCLUSION, Extension, HSREQ, HSRSP, Handshake, Parameters, SID};

const INDUCTION: [u8; 48] = [
    0, 0, 0, 4, 0, 0, 0, 2, 0, 0, 0, 71, 0, 0, 5, 0xdc, 0, 0, 0x20, 0, 0, 0, 0, 1, 0, 0, 0, 42, 0,
    0, 0, 0, 1, 0, 0, 127, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

//~ models ietf-sharabayko-srt#4.3.1.1
#[test]
fn induction_keeps_each_address_word_in_little_endian_order() {
    let hello = Handshake::induction(42, 71, Ipv4Addr::LOCALHOST.into());
    assert_eq!(hello.to_bytes().unwrap(), INDUCTION);
    let (read, tail) = Handshake::read(&INDUCTION).unwrap();
    assert_eq!(read, hello);
    assert_eq!(tail, []);
    let v6 = Handshake::induction(42, 71, Ipv6Addr::LOCALHOST.into());
    assert_eq!(v6.address, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]);
    let addr = "2001:db8:1234:5678:9abc:def0:1122:3344".parse().unwrap();
    let v6 = Handshake::induction(42, 71, addr);
    assert_eq!(
        v6.address,
        [
            0xb8, 0x0d, 1, 0x20, 0x78, 0x56, 0x34, 0x12, 0xf0, 0xde, 0xbc, 0x9a, 0x44, 0x33, 0x22,
            0x11,
        ]
    );
    for n in 0..48 {
        assert_eq!(Handshake::read(&INDUCTION[..n]), Err(Error::Handshake));
    }
}

//~ models ietf-sharabayko-srt#3.2.1.1
#[test]
fn conclusion_keeps_extensions_in_order_and_uses_word_counts() {
    let mut request = Handshake::induction(42, 71, Ipv4Addr::LOCALHOST.into());
    request.version = 5;
    request.kind = CONCLUSION;
    request.extension = 5;
    request.cookie = 0x1234_5678;
    let mut bytes = request.to_bytes().unwrap();
    let params = Parameters {
        version: 0x0001_0506,
        flags: 0xbf,
        receive_ms: 120,
        send_ms: 150,
    };
    Extension {
        kind: HSREQ,
        data: &params.to_bytes().unwrap(),
    }
    .append(&mut bytes)
    .unwrap();
    Extension::append_stream_id("hello", &mut bytes).unwrap();
    Extension {
        kind: 0x9876,
        data: &[],
    }
    .append(&mut bytes)
    .unwrap();
    assert_eq!(
        bytes[48..],
        [
            0, 1, 0, 3, 0, 1, 5, 6, 0, 0, 0, 0xbf, 0, 120, 0, 150, 0, 5, 0, 2, b'l', b'l', b'e',
            b'h', 0, 0, 0, b'o', 0x98, 0x76, 0, 0,
        ]
    );
    let (fixed, tail) = Handshake::read(&bytes).unwrap();
    assert_eq!(fixed, request);
    let mut list = Extension::read(tail);
    let req = list.next().unwrap().unwrap();
    assert_eq!(req.kind, HSREQ);
    assert_eq!(Parameters::decode_exact(req.data).unwrap(), params);
    assert_eq!(req.stream_id(), Err(Error::StreamId));
    let id = list.next().unwrap().unwrap();
    assert_eq!(id.kind, SID);
    assert_eq!(id.stream_id().unwrap(), "hello");
    assert_eq!(
        list.next(),
        Some(Ok(Extension {
            kind: 0x9876,
            data: &[]
        }))
    );
    assert_eq!(list.next(), None);
    let reply = [0, 2, 0, 3, 0, 1, 5, 6, 0, 0, 0, 0xbf, 0, 220, 0, 220];
    let ext = Extension::read(&reply).next().unwrap().unwrap();
    assert_eq!(ext.kind, HSRSP);
    assert_eq!(Parameters::decode_exact(ext.data).unwrap().receive_ms, 220);
}

#[test]
fn a_truncated_extension_stops_iteration_after_one_error() {
    let bytes = [0, 5, 0, 1, 0, 0, 0, b'x', 0x80, 42, 0xff, 0xff, 0, 0, 0, 0];
    for n in 1..=bytes.len() {
        let mut list = Extension::read(&bytes[..n]);
        if n >= 8 {
            assert_eq!(list.next().unwrap().unwrap().stream_id().unwrap(), "x");
        }
        if n != 8 {
            assert_eq!(list.next(), Some(Err(Error::Extension)));
        }
        assert_eq!(list.next(), None);
    }
    for n in [1, 2, 3, 5, 65536 * 4] {
        let mut buf = vec![7, 8, 9];
        let ext = Extension {
            kind: 1,
            data: &vec![0; n],
        };
        assert_eq!(ext.append(&mut buf), Err(Error::Extension));
        assert_eq!(buf, [7, 8, 9]);
    }
}

//~ models ietf-sharabayko-srt#3.2.1.3
#[test]
fn stream_id_is_utf8_across_word_boundaries_and_has_unambiguous_padding() {
    for name in ["a", "bc", "abc", "live", "abc音声", &"é".repeat(256)] {
        let mut bytes = Vec::new();
        Extension::append_stream_id(name, &mut bytes).unwrap();
        let ext = Extension::read(&bytes).next().unwrap().unwrap();
        assert_eq!(ext.stream_id().unwrap(), name);
    }
    for name in ["", "one\0two", &"z".repeat(513)] {
        let mut bytes = vec![7];
        assert_eq!(
            Extension::append_stream_id(name, &mut bytes),
            Err(Error::StreamId)
        );
        assert_eq!(bytes, [7]);
    }
    for data in [
        &[0, b'b', 0, b'a'][..],
        &[0, 0, 0, 0],
        &[0xff; 4],
        &[1; 516],
        &[1; 3],
    ] {
        assert_eq!(
            Extension { kind: SID, data }.stream_id(),
            Err(Error::StreamId)
        );
    }
}
