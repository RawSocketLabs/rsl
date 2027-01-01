//! Fixed data-packet examples from the layout in RFC 3550 §§5.1 and 5.3.1.

use rtp::{Error, Extension, Header, Packet, Sender};

const HEADER: Header = Header::new(96, 0xfffe, 0x0102_0304, 0x89ab_cdef);

#[test]
fn only_the_fixed_header_is_required() {
    let expected = [0x80, 0x60, 0xff, 0xfe, 1, 2, 3, 4, 0x89, 0xab, 0xcd, 0xef];
    let packet = Packet::decode(&expected).unwrap();
    packet.check_v2().unwrap();
    assert_eq!(packet.header, HEADER);
    assert_eq!(packet.csrcs().len(), 0);
    assert_eq!(packet.extension, None);
    assert_eq!(packet.payload, b"");
    assert_eq!(packet.padding, b"");
    let mut out = vec![0xff; 100];
    Packet::new(HEADER, &[]).write(&mut out).unwrap();
    assert_eq!(out, expected);
}

#[test]
fn all_optional_fields_and_an_unaligned_datagram() {
    let bytes = [
        0, // One octet before the packet starts.
        0xb2, 0xe0, 0xff, 0xfe, 1, 2, 3, 4, 0x89, 0xab, 0xcd, 0xef, 0, 0, 0, 1, 0xde, 0xad, 0xbe,
        0xef, 0x10, 0, 0, 2, 0, 1, 2, 3, 4, 5, 6, 7, 0x61, 0x80, 0x02, 0, 0, 3,
    ];
    let input = &bytes[1..];
    let packet = Packet::decode(input).unwrap();
    packet.check_v2().unwrap();
    assert_eq!(packet.header, HEADER.marked(true));
    assert_eq!(packet.csrcs().rev().collect::<Vec<_>>(), [0xdead_beef, 1]);
    let extension = packet.extension.unwrap();
    assert_eq!(extension.profile, 0x1000);
    assert_eq!(extension.data.as_ptr_range(), input[24..32].as_ptr_range());
    assert_eq!(packet.payload.as_ptr_range(), input[32..35].as_ptr_range());
    assert_eq!(packet.padding.as_ptr_range(), input[35..].as_ptr_range());
    assert_eq!(packet.encoded_len().unwrap(), input.len());
    let mut out = Vec::with_capacity(input.len());
    let buffer = out.as_ptr();
    packet.write(&mut out).unwrap();
    assert_eq!(out, input);

    let mut new =
        Packet::new(HEADER.marked(true), &[0x61, 0x80, 0x02]).with_csrcs(&[1, 0xdead_beef]);
    new.extension = Some(Extension {
        profile: 0x1000,
        data: &[0, 1, 2, 3, 4, 5, 6, 7],
    });
    new.padding = &[0, 0, 3];
    out.fill(0xff);
    new.write(&mut out).unwrap();
    assert_eq!(out, input);
    assert_eq!(buffer, out.as_ptr());
}

#[test]
fn empty_extension_and_largest_mixer_list() {
    let ids = [u32::MAX; 15];
    let mut packet = Packet::new(Header::new(127, u16::MAX, 0, 0), &[0]).with_csrcs(&ids);
    packet.extension = Some(Extension {
        profile: 0xffff,
        data: &[],
    });
    packet.padding = &[1];
    let mut out = Vec::new();
    packet.write(&mut out).unwrap();
    assert_eq!(&out[..4], [0xbf, 0x7f, 0xff, 0xff]);
    assert_eq!(&out[12..72], &[0xff; 60]);
    assert_eq!(&out[72..], [0xff, 0xff, 0, 0, 0, 1]);
    let read = Packet::decode(&out).unwrap();
    read.check_v2().unwrap();
    assert!(read.csrcs().eq(ids));
    assert_eq!(read.extension, packet.extension);
    assert_eq!(read.payload, [0]);
    assert_eq!(read.padding, [1]);
}

#[test]
fn maximum_extension_word_count_and_padding_count() {
    let words = vec![17; usize::from(u16::MAX) * 4];
    let mut padding = [0; 255];
    padding[254] = 255;
    let mut packet = Packet::new(HEADER, &[9]);
    packet.padding = &padding;
    packet.extension = Some(Extension {
        profile: 0,
        data: &words,
    });
    let mut out = Vec::new();
    packet.write(&mut out).unwrap();
    assert_eq!(&out[12..16], [0, 0, 255, 255]);
    let read = Packet::decode(&out).unwrap();
    assert_eq!(read.extension, packet.extension);
    assert_eq!(read.payload, [9]);
    assert_eq!(read.padding, padding);
    read.check_v2().unwrap();
}

#[test]
fn inspection_and_exact_copy_precede_session_policy() {
    for (version, body, error) in [
        (1, &[9, 1][..], Error::Version(1)),
        (2, &[9, 0x78, 2], Error::Padding),
        (2, &[0, 2], Error::Padding),
    ] {
        let mut input = vec![0; 12];
        input[0] = (version << 6) | 0x20;
        input.extend_from_slice(body);
        let packet = Packet::decode(&input).unwrap();
        assert_eq!(packet.header.version, version);
        assert_eq!(packet.check_v2(), Err(error));
        let mut copy = Vec::new();
        packet.write(&mut copy).unwrap();
        assert_eq!(copy, input);
    }
}

#[test]
fn control_packet_numbers_are_reserved_but_can_be_inspected_and_copied() {
    for pt in [72, 73] {
        for marked in [false, true] {
            let mut bytes = [0; 13];
            bytes[0] = 0x80;
            bytes[1] = pt | (u8::from(marked) << 7);
            let packet = Packet::decode(&bytes).unwrap();
            assert_eq!(packet.header.payload_type, pt);
            assert_eq!(packet.header.marker, marked);
            assert_eq!(packet.check_v2(), Err(Error::ReservedPayloadType(pt)));
            let mut out = Vec::new();
            packet.write(&mut out).unwrap();
            assert_eq!(out, bytes);
        }
    }
}

#[test]
fn a_complete_payload_uses_the_negotiated_fields_until_confirmed() {
    let mut sender = Sender::new(0x89ab_cdef, 0xfffe);
    let mut out = vec![0; 256];
    let start = out.as_ptr();
    let data = [0, 1, 0, 2];
    let first = sender
        .prepare_payload(96, 0x0102_0304, true, &data, &mut out)
        .unwrap();
    let expected = first.bytes().to_vec();
    assert_eq!(first.bytes().as_ptr(), start);
    let packet = Packet::decode(first.bytes()).unwrap();
    assert_eq!(packet.header, HEADER.marked(true));
    assert_eq!(packet.payload, data);
    assert_eq!(first.sender().packet_count(), 0);

    let retry = sender
        .prepare_payload(96, 0x0102_0304, true, &data, &mut out)
        .unwrap();
    assert_eq!(retry.bytes(), expected);
    retry.sent();
    assert_eq!(sender.packet_count(), 1);
    assert_eq!(sender.octet_count(), 4);
    assert_eq!(sender.next_sequence(), 0xffff);
}

#[test]
fn rejected_payload_types_preserve_the_datagram_and_source() {
    let mut sender = Sender::new(1, 42);
    let mut out = vec![1, 2, 3];
    for pt in [72, 73, 128, 255] {
        let error = sender
            .prepare_payload(pt, 0, false, &[1, 2, 3, 4], &mut out)
            .unwrap_err();
        assert_eq!(
            error,
            if pt > 127 {
                Error::PayloadType(pt)
            } else {
                Error::ReservedPayloadType(pt)
            }
        );
        assert_eq!(out, [1, 2, 3]);
        assert_eq!(sender.next_sequence(), 42);
        assert_eq!(sender.packet_count(), 0);
        assert_eq!(sender.octet_count(), 0);
    }
}
