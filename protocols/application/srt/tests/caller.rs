//! Exercise both exchanges with deterministic IDs and no clock or socket.

use core::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use core::time::Duration;
use srt::handshake::{CONCLUSION, Extension, HSREQ, HSRSP, Handshake, MAGIC, Parameters};
use srt::{Call, Caller, Error, Packet, control};

const LOCAL: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const PEER: u32 = 97;
const HERE: u32 = 42;
const INITIAL: u32 = 71;
const COOKIE: u32 = 0xfedc_ba98;

fn challenge(socket: u32) -> Handshake {
    Handshake {
        version: 5,
        extension: MAGIC,
        cookie: COOKIE,
        ..Handshake::induction(socket, INITIAL, LOCAL)
    }
}

fn answer() -> Handshake {
    Handshake {
        kind: CONCLUSION,
        extension: 1,
        ..challenge(PEER)
    }
}

fn response(flags: u32, delay: u16) -> Vec<u8> {
    let mut tail = Vec::new();
    let params = Parameters {
        version: 0x01_05_06,
        flags,
        receive_ms: delay,
        send_ms: 300,
    };
    Extension {
        kind: HSRSP,
        data: &params.to_bytes().unwrap(),
    }
    .append(&mut tail)
    .unwrap();
    tail
}

fn accept(caller: &mut Caller, field: Handshake, tail: &[u8]) -> Result<bool, Error> {
    let mut bytes = field.to_bytes().unwrap();
    bytes.extend_from_slice(tail);
    caller.receive(&Packet::control(control::HANDSHAKE, 0, 99, HERE, &bytes))
}

fn request(caller: &Caller) -> Packet<'_> {
    caller.request(Duration::ZERO).unwrap()
}

fn start() -> Caller {
    Call::default().start(LOCAL, HERE, INITIAL).unwrap()
}

//~ models ietf-sharabayko-srt#4.3.1
#[test]
fn four_messages_with_stream_id_and_echoed_induction_socket() {
    let mut caller = Call::default()
        .latency_ms(150)
        .stream_id("here/🎙")
        .start(LOCAL, HERE, INITIAL)
        .unwrap();
    assert_eq!(caller.connection(), None);
    let induction = request(&caller);
    assert_eq!(induction.destination, 0);
    assert_eq!(
        induction.payload,
        Handshake::induction(HERE, INITIAL, LOCAL)
            .to_bytes()
            .unwrap()
    );
    assert!(accept(&mut caller, challenge(HERE), &[]).unwrap());

    {
        let request = request(&caller);
        assert_eq!(request.destination, 0);
        let (field, tail) = Handshake::read(request.payload).unwrap();
        assert_eq!(
            field,
            Handshake {
                kind: CONCLUSION,
                extension: 5,
                ..challenge(HERE)
            }
        );
        let mut exts = Extension::read(tail);
        let req = exts.next().unwrap().unwrap();
        assert_eq!(req.kind, HSREQ);
        let params = Parameters::decode_exact(req.data).unwrap();
        assert_eq!(params.send_ms, 150);
        assert_eq!(params.receive_ms, 0);
        assert_eq!(params.flags, 0x2d);
        assert_eq!(exts.next().unwrap().unwrap().stream_id().unwrap(), "here/🎙");
        assert!(exts.next().is_none());
    }

    assert!(accept(&mut caller, answer(), &response(0xbf, 220)).unwrap());
    let session = caller.connection().unwrap();
    assert_eq!(session.local(), HERE);
    assert_eq!(session.peer(), PEER);
    assert_eq!(session.initial(), INITIAL);
    assert_eq!(session.latency(), Duration::from_millis(220));
    assert_eq!(session.window(), 8192);
    assert_eq!(session.payload_limit(), 1456);
    assert!(caller.request(Duration::ZERO).is_none());
    assert!(!accept(&mut caller, answer(), &response(0xbf, 120)).unwrap());
    assert_eq!(caller.connection(), Some(session));
}

//~ models ietf-sharabayko-srt#4.3.1.2
#[test]
fn use_announced_id_for_conclusion_and_tighter_limits_for_data() {
    let mut caller = Call::default()
        .start(Ipv6Addr::LOCALHOST.into(), HERE, 0x7fff_ffff)
        .unwrap();
    assert!(accept(&mut caller, challenge(77), &[]).unwrap());
    {
        let request = request(&caller);
        assert_eq!(request.destination, 77);
        assert_eq!(request.payload.len(), 64);
        let (field, _) = Handshake::read(request.payload).unwrap();
        assert_eq!(field.extension, 1);
    }
    let ack = Handshake {
        initial: 0x7fff_ffff,
        mtu: 1280,
        window: 60,
        cookie: 0,
        ..answer()
    };
    assert!(accept(&mut caller, ack, &response(0x3e, 75)).unwrap());
    let c = caller.connection().unwrap();
    assert_eq!(c.window(), 60);
    assert_eq!(c.payload_limit(), 1216);
    assert_eq!(c.initial(), 0x7fff_ffff);
    assert_eq!(c.latency(), Duration::from_millis(120));
}

#[test]
fn ignore_reordering_wrong_destination_and_duplicates_without_reset() {
    let mut c = start();
    let payload = challenge(HERE).to_bytes().unwrap();
    let pending = request(&c).payload.to_vec();
    for n in 0..payload.len() {
        let short = Packet::control(control::HANDSHAKE, 0, 0, HERE, &payload[..n]);
        assert!(!c.receive(&short).unwrap());
        assert_eq!(request(&c).payload, pending);
    }
    assert!(
        !c.receive(&Packet::control(control::HANDSHAKE, 0, 0, 1, &payload))
            .unwrap()
    );
    assert!(
        !c.receive(&Packet::control(control::KEEP_ALIVE, 0, 0, HERE, &payload))
            .unwrap()
    );
    assert!(!accept(&mut c, answer(), &response(0xbf, 120)).unwrap());
    assert_eq!(request(&c).payload.len(), 48);
    assert!(accept(&mut c, challenge(77), &[]).unwrap());
    let delayed = Handshake {
        cookie: 99,
        ..challenge(22)
    };
    assert!(!accept(&mut c, delayed, &[]).unwrap());
    let retry = c.request(Duration::from_micros((1 << 32) + 19)).unwrap();
    assert_eq!(retry.timestamp, 19);
    assert_eq!(retry.destination, 77);
    assert_eq!(retry.payload, request(&c).payload);
    assert_eq!(Handshake::read(retry.payload).unwrap().0.cookie, COOKIE);
}

#[test]
fn reject_invalid_settings_before_the_first_request() {
    for invalid in ["", "a\0b", &"z".repeat(513)] {
        assert_eq!(
            Call::default().stream_id(invalid).validate(),
            Err(Error::StreamId)
        );
    }
    assert!(Call::default().latency_ms(0).validate().is_err());
    assert!(Call::default().start(LOCAL, 0, INITIAL).is_err());
    assert!(Call::default().start(LOCAL, HERE, 1 << 31).is_err());
}

#[test]
fn no_fallback_for_legacy_or_encrypted_responses() {
    let mut c = start();
    for field in [
        Handshake {
            encryption: 2,
            ..challenge(HERE)
        },
        Handshake {
            extension: 0,
            ..challenge(HERE)
        },
        Handshake {
            version: 4,
            ..challenge(HERE)
        },
    ] {
        assert!(accept(&mut c, field, &[]).is_err());
        assert_eq!(request(&c).payload.len(), 48);
    }
    let rejection = Handshake {
        kind: 1009,
        ..challenge(HERE)
    };
    assert_eq!(accept(&mut c, rejection, &[]), Err(Error::Rejected(1009)));
    assert!(accept(&mut c, challenge(HERE), &[]).unwrap());
    assert_eq!(accept(&mut c, rejection, &[]), Err(Error::Rejected(1009)));
    for field in [
        Handshake {
            encryption: 2,
            ..answer()
        },
        Handshake {
            extension: 3,
            ..answer()
        },
        Handshake {
            socket: 0,
            ..answer()
        },
        Handshake {
            initial: 0,
            ..answer()
        },
        Handshake {
            window: 0,
            ..answer()
        },
        Handshake {
            mtu: 44,
            ..answer()
        },
    ] {
        assert!(accept(&mut c, field, &response(0xbf, 120)).is_err());
        assert!(c.connection().is_none());
    }
}

#[test]
fn require_exactly_one_complete_response_for_live_delivery() {
    let mut c = start();
    assert!(accept(&mut c, challenge(HERE), &[]).unwrap());
    let tail = response(0xbf, 120);
    let pending = request(&c).payload.to_vec();
    for n in 0..tail.len() {
        assert!(!accept(&mut c, answer(), &tail[..n]).unwrap());
        assert_eq!(request(&c).payload, pending);
    }
    let mut malformed = tail.clone();
    malformed.push(0);
    assert!(!accept(&mut c, answer(), &malformed).unwrap());
    for flags in [0xff, 0xbd, 0xbb, 0xb7, 0xaf, 0x9f] {
        assert!(accept(&mut c, answer(), &response(flags, 120)).is_err());
    }
    let extra = tail.repeat(2);
    assert!(accept(&mut c, answer(), &extra).is_err());
    let mut other = tail.clone();
    other[1] = 3;
    assert!(accept(&mut c, answer(), &other).is_err());
    assert!(c.connection().is_none());
    assert!(accept(&mut c, answer(), &tail).unwrap());
}
