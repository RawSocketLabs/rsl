//! RTP/AVP transport packet boundaries and transmission state.

use rtp::{Error, Extension, Header, Mp2t, Packet, Sender};

fn transport(count: usize) -> Vec<u8> {
    let mut bytes = vec![0xff; count * 188];
    for (i, packet) in bytes.chunks_exact_mut(188).enumerate() {
        packet[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10 | u8::try_from(i % 16).unwrap()]);
    }
    bytes
}

#[test]
fn a_group_keeps_whole_transport_packets_and_the_clock_of_its_first_byte() {
    let payload = transport(7);
    let group = Mp2t::new(0x1234_5678, &payload).unwrap();
    let mut sender = Sender::new(0x89ab_cdef, 0x4321);
    let mut out = Vec::new();
    let prepared = group.prepare(&mut sender, &mut out).unwrap();
    let bytes = prepared.bytes();
    assert_eq!(bytes.len(), 1328);
    assert_eq!(
        &bytes[..12],
        &[
            0x80, 33, 0x43, 0x21, 0x12, 0x34, 0x56, 0x78, 0x89, 0xab, 0xcd, 0xef
        ]
    );
    let received = Mp2t::read(&Packet::decode(bytes).unwrap()).unwrap();
    assert_eq!(received, group);
    assert_eq!(received.bytes().as_ptr_range(), bytes[12..].as_ptr_range());
    assert_eq!(received.packets().len(), 7);
    assert!(received.packets().eq(payload.chunks_exact(188)));
    prepared.sent();
    assert_eq!(sender.packet_count(), 1);
    assert_eq!(sender.octet_count(), 1316);
    assert_eq!(sender.ssrc(), 0x89ab_cdef);
}

#[test]
fn failed_attempts_preserve_sequence_and_only_a_clock_jump_sets_the_marker() {
    let payload = transport(1);
    let group = Mp2t::new(u32::MAX, &payload).unwrap();
    let mut sender = Sender::new(52, u16::MAX);
    let mut bytes = Vec::with_capacity(200);
    let start = bytes.as_ptr();
    let first = {
        let retry = group.prepare(&mut sender, &mut bytes).unwrap();
        retry.bytes().to_vec()
    };
    assert_eq!(sender.next_sequence(), u16::MAX);
    assert_eq!((sender.packet_count(), sender.octet_count()), (0, 0));
    let retry = group.prepare(&mut sender, &mut bytes).unwrap();
    assert_eq!(retry.bytes(), first);
    retry.sent();
    assert_eq!(sender.next_sequence(), 0);

    for (time, discontinuity, sequence) in [(9, false, 0), (3, true, 1), (3, false, 2)] {
        let mut next = Mp2t::new(time, &payload).unwrap();
        next.discontinuity = discontinuity;
        let prepared = next.prepare(&mut sender, &mut bytes).unwrap();
        let packet = Packet::decode(prepared.bytes()).unwrap();
        assert_eq!(
            packet.header,
            Header::new(33, sequence, time, 52).marked(discontinuity)
        );
        assert_eq!(Mp2t::read(&packet).unwrap(), next);
        prepared.sent();
    }
    assert_eq!(bytes.as_ptr(), start);
    assert_eq!(sender.next_sequence(), 3);
    assert_eq!((sender.packet_count(), sender.octet_count()), (4, 752));
}

#[test]
fn payload_capacity_excludes_the_rtp_header() {
    for (size, count) in [
        (0, 0),
        (11, 0),
        (199, 0),
        (200, 1),
        (1327, 6),
        (1328, 7),
        (1472, 7),
    ] {
        assert_eq!(Mp2t::capacity(size), count);
    }
    assert_eq!(Mp2t::capacity(usize::MAX), (usize::MAX - 12) / 188);
    assert_eq!(Mp2t::CLOCK_RATE, 90_000);
}

#[test]
fn the_mapper_sees_no_header_extension_or_padding() {
    let payload = transport(2);
    let mut packet = Packet::new(Header::new(33, 27, 90_000, 32), &payload).with_csrcs(&[1, 2]);
    packet.extension = Some(Extension {
        profile: 0xbeef,
        data: &[7; 12],
    });
    packet.padding = &[0, 0, 0, 4];
    let mut bytes = Vec::new();
    packet.write(&mut bytes).unwrap();
    let received = Mp2t::read(&Packet::decode(&bytes).unwrap()).unwrap();
    assert_eq!(received.bytes(), payload);
    assert_eq!(received.timestamp, 90_000);
}

#[test]
fn reject_type_mismatches_and_a_bad_sync_byte_even_in_the_last_packet() {
    let mut bytes = transport(7);
    for size in [0, 1, 187, 189, 377, bytes.len() - 1] {
        assert_eq!(Mp2t::new(0, &bytes[..size]), Err(Error::Mp2tLength(size)));
    }
    let mut packet = Packet::new(Header::new(96, 1, 0, 1), &bytes);
    assert_eq!(
        Mp2t::read(&packet),
        Err(Error::UnexpectedPayloadType {
            expected: 33,
            actual: 96
        })
    );
    packet.header.payload_type = 33;
    packet.header.version = 1;
    assert_eq!(Mp2t::read(&packet), Err(Error::Version(1)));
    for offset in (0..bytes.len()).step_by(188) {
        bytes[offset] = 1;
        let packet = Packet::new(Header::new(33, 1, 0, 1), &bytes);
        assert_eq!(Mp2t::read(&packet), Err(Error::Mp2tSync(offset)));
        bytes[offset] = 0x47;
    }
}
