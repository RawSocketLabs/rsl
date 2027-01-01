//! Independent wire layouts, including low and high bits of every field.

use srt::{Ack, Header, Loss, Measurements, Packet, Position, Rates, control};

//~ models ietf-sharabayko-srt#3.1
#[test]
fn decode_data_and_keep_the_payload_borrowed() {
    let bytes = [
        0x71, 0x23, 0x45, 0x67, 0xb6, 0xab, 0xcd, 0xef, 0x00, 0x00, 0x03, 0xe8, 0x12, 0x34, 0x56,
        0x78, 0x47, 0x00,
    ];
    let data = Packet::decode(&bytes).unwrap();
    assert_eq!(
        data.header,
        Header::Data {
            sequence: 0x7123_4567,
            position: Position::First,
            ordered: true,
            key: 2,
            retransmitted: true,
            message: 0x02ab_cdef,
        }
    );
    assert_eq!(data.timestamp, 1000);
    assert_eq!(data.destination, 0x1234_5678);
    assert_eq!(data.payload.as_ptr(), bytes[16..].as_ptr());
    assert_eq!(data.payload, &bytes[16..]);
    assert_eq!(data.prefix().unwrap(), bytes[..16]);
    let mut output = vec![0; 100];
    data.write(&mut output).unwrap();
    assert_eq!(output, bytes);
}

#[test]
fn one_message_and_every_fragment_position() {
    let mut data = Packet::data(11, 22, 33, 44, &[0x47]);
    let mut bytes = Vec::new();
    data.write(&mut bytes).unwrap();
    assert_eq!(
        bytes,
        [0, 0, 0, 11, 0xc0, 0, 0, 22, 0, 0, 0, 33, 0, 0, 0, 44, 0x47,]
    );
    for (position, flag) in [
        (Position::Middle, 0),
        (Position::Last, 0x40),
        (Position::First, 0x80),
        (Position::Single, 0xc0),
    ] {
        let Header::Data { position: here, .. } = &mut data.header else {
            panic!()
        };
        *here = position;
        data.write(&mut bytes).unwrap();
        assert_eq!(bytes[4], flag);
        assert_eq!(Packet::decode(&bytes).unwrap(), data);
    }
}

//~ models ietf-sharabayko-srt#3.2
#[test]
fn control_keeps_unknown_types_and_subtypes() {
    let bytes = [
        0x83, 0x21, 0x98, 0x76, 0xaa, 0xbb, 0xcc, 0xdd, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 42, 1, 2,
        3,
    ];
    let packet = Packet::decode(&bytes).unwrap();
    assert_eq!(
        packet.header,
        Header::Control {
            kind: 0x321,
            subtype: 0x9876,
            info: 0xaabb_ccdd
        }
    );
    assert_eq!(packet.timestamp, u32::MAX);
    assert_eq!(packet.payload, [1, 2, 3]);
    assert_eq!(packet.prefix().unwrap(), bytes[..16]);
    let ack = Packet::control(control::ACK_ACK, 71, 0, 42, &[]);
    assert_eq!(
        ack.prefix().unwrap(),
        [0x80, 6, 0, 0, 0, 0, 0, 71, 0, 0, 0, 0, 0, 0, 0, 42]
    );
}

//~ models ietf-sharabayko-srt#3.2.4
#[test]
fn acknowledgements_name_the_first_outstanding_packet() {
    let payload = [
        0, 0, 0, 20, 0, 0, 1, 0, 0, 0, 0, 13, 0, 0, 4, 0, 0, 0, 0, 34, 0, 0, 0, 90, 0, 1, 0, 0,
    ];
    let measurements = Measurements {
        next: 20,
        rtt: 256,
        variation: 13,
        available: 1024,
    };
    let rates = Rates {
        packets: 34,
        capacity: 90,
        bytes: 65536,
    };
    for (size, expected) in [
        (4, Ack::Light(20)),
        (16, Ack::Small(measurements)),
        (
            28,
            Ack::Full {
                measurements,
                rates,
            },
        ),
    ] {
        let ack = Ack::decode(&payload[..size]).unwrap();
        assert_eq!(ack, expected);
        assert_eq!(ack.next_sequence(), 20);
    }
}

//~ models ietf-sharabayko-srt#A
#[test]
fn loss_ranges_are_inclusive_and_never_expanded() {
    let payload = [
        0, 0, 0, 7, 0x80, 0, 0, 11, 0, 0, 0, 20, 0x80, 0, 0, 0, 0x7f, 0xff, 0xff, 0xff, 0, 0, 0, 42,
    ];
    let list = Loss::read(&payload).collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(
        list,
        [
            Loss::Single(7),
            Loss::Range {
                first: 11,
                last: 20
            },
            Loss::Range {
                first: 0,
                last: 0x7fff_ffff
            },
            Loss::Single(42),
        ]
    );
}
