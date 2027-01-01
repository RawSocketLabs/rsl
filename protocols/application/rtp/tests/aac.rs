//! RFC 3640 single-access-unit boundaries and sender accounting.

use rtp::{AacHbr, Error, Header, Packet, Sender};

#[test]
fn exact_wire_image_and_delivery_accounting() {
    let frame = AacHbr::new(0x1234_5678, &[0x80, 0, 1]).unwrap();
    let mut sender = Sender::new(0x89ab_cdef, u16::MAX);
    let mut out = Vec::new();
    let expected = [
        0x80, 0xe1, 0xff, 0xff, 0x12, 0x34, 0x56, 0x78, 0x89, 0xab, 0xcd, 0xef, 0, 16, 0, 24, 0x80,
        0, 1,
    ];
    {
        let pending = frame.prepare(&mut sender, 97, 19, &mut out).unwrap();
        assert_eq!(pending.bytes(), expected);
    }
    assert_eq!(sender.next_sequence(), u16::MAX);
    assert_eq!(sender.packet_count(), 0);
    assert_eq!(sender.octet_count(), 0);
    let retry = frame.prepare(&mut sender, 97, 19, &mut out).unwrap();
    assert_eq!(retry.bytes(), expected);
    retry.sent();
    assert_eq!(sender.next_sequence(), 0);
    assert_eq!(sender.packet_count(), 1);
    assert_eq!(sender.octet_count(), 7);
}

#[test]
fn every_representable_size_is_in_bytes_with_zero_initial_index() {
    let mut sender = Sender::new(1, 2);
    let mut out = Vec::new();
    let data = [0x96; 8191];
    for n in 1_u16..=8191 {
        let len = usize::from(n);
        let frame = AacHbr::new(u32::MAX, &data[..len]).unwrap();
        assert_eq!(AacHbr::datagram_len(len), Ok(16 + len));
        let pending = frame.prepare(&mut sender, 96, n + 16, &mut out).unwrap();
        let bytes = pending.bytes();
        assert_eq!(&bytes[12..14], &[0, 16]);
        assert_eq!(&bytes[14..16], &(n << 3).to_be_bytes());
        let packet = Packet::decode(bytes).unwrap();
        let parsed = AacHbr::read_single(&packet, 96).unwrap();
        assert_eq!(parsed, frame);
        assert_eq!(parsed.bytes().as_ptr_range(), bytes[16..].as_ptr_range());
        pending.sent();
    }
}

#[test]
fn invalid_sizes_and_session_parameters_leave_storage_and_counters_alone() {
    for n in [0, 8192, 65537, usize::MAX] {
        assert_eq!(AacHbr::datagram_len(n), Err(Error::AacLength(n)));
    }
    assert_eq!(AacHbr::new(0, &[]), Err(Error::AacLength(0)));
    assert_eq!(AacHbr::new(0, &[0; 8192]), Err(Error::AacLength(8192)));

    let mut sender = Sender::new(1, 2);
    let mut out = vec![3];
    let frame = AacHbr::new(0, &[0x2a]).unwrap();
    for (pt, limit, error) in [
        (97, 16, Error::AacBudget(16)),
        (97, 0, Error::AacBudget(0)),
        (72, 17, Error::ReservedPayloadType(72)),
        (128, 17, Error::PayloadType(128)),
    ] {
        assert_eq!(
            frame.prepare(&mut sender, pt, limit, &mut out).unwrap_err(),
            error
        );
        assert_eq!(out, [3]);
        assert_eq!(sender.next_sequence(), 2);
        assert_eq!(sender.packet_count(), 0);
        assert_eq!(sender.octet_count(), 0);
    }
}

#[test]
fn reject_aggregation_fragmentation_and_inconsistent_sizes() {
    let header = Header::new(97, 2, 0, 1).marked(true);
    let valid = [0, 16, 0, 8, 0x2a];
    let read = |header, payload| AacHbr::read_single(&Packet::new(header, payload), 97);
    for i in 0..valid.len() {
        assert!(read(header, &valid[..i]).is_err());
    }
    for payload in [
        &[0, 32, 0, 8, 0, 8, 1, 2][..],
        &[0, 16, 0, 16, 1],
        &[0, 16, 0, 8, 1, 2],
        &[0, 16, 0, 9, 1],
        &[0, 15, 0, 8, 1],
        &[0, 16, 0, 0],
    ] {
        assert!(read(header, payload).is_err());
    }
    assert_eq!(read(header.marked(false), &valid), Err(Error::AacHeader));
    assert_eq!(
        read(Header::new(96, 2, 0, 1).marked(true), &valid),
        Err(Error::UnexpectedPayloadType {
            expected: 97,
            actual: 96
        })
    );
    assert_eq!(
        read(
            Header {
                version: 1,
                ..header
            },
            &valid
        ),
        Err(Error::Version(1))
    );
}
