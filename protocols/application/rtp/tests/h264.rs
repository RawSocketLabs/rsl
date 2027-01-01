//! Non-interleaved H.264 payloads and retryable output.

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use rtp::{Error, H264, Header, Packet, Sender};

fn read(payload: &[u8]) -> Result<H264<'_>, Error> {
    H264::read(&Packet::new(Header::new(96, 1, 2, 3), payload), 96)
}

#[test]
fn validate_every_member_before_yielding_an_aggregate() {
    let bytes = [0x78, 0, 2, 6, 128, 0, 3, 0x67, 12, 34, 0, 1, 0x68];
    let H264::StapA(group) = read(&bytes).unwrap() else {
        panic!("expected STAP-A")
    };
    let mut units = group.units();
    assert_eq!(
        units.next().unwrap().as_ptr_range(),
        bytes[3..5].as_ptr_range()
    );
    assert_eq!(units.next(), Some(&bytes[7..10]));
    assert_eq!(units.next(), Some(&bytes[12..]));
    assert_eq!(units.next(), None);

    // Only the complete prefix ending after the SPS also has the right NRI.
    for n in 0..bytes.len() {
        assert_eq!(read(&bytes[..n]).is_ok(), n == 10, "prefix of length {n}");
    }
    assert_eq!(read(&[24, 0, 0]), Err(Error::H264Aggregate(3)));
    assert_eq!(
        read(&[24, 0, 1, 6, 0, 2, 28, 1]),
        Err(Error::H264Aggregate(6))
    );
    assert_eq!(read(&[24, 0, 1, 24]), Err(Error::H264Aggregate(3)));
    assert_eq!(read(&[0x78, 0, 1, 0x87]), Err(Error::H264Aggregate(0)));
    assert!(read(&[0xf8, 0, 1, 0x87, 0, 1, 0x68]).is_ok());
    assert_eq!(read(&[0xf8, 0, 1, 0x68]), Err(Error::H264Aggregate(0)));
}

#[test]
fn reserved_members_do_not_hide_valid_neighbors() {
    for kind in [0, 30, 31] {
        let mut bytes = [0xf8, 0, 2, 9, 240, 0, 1, 0xe0 | kind, 0, 2, 12, 128];
        let H264::StapA(group) = read(&bytes).unwrap() else {
            panic!("expected STAP-A")
        };
        assert!(group.units().eq([&bytes[3..5], &bytes[10..]]));

        // Only the reserved member carries F and the highest NRI.
        for wrong in [0x78, 0x98] {
            bytes[0] = wrong;
            assert_eq!(read(&bytes), Err(Error::H264Aggregate(0)));
        }
        let alone = [24, 0, 1, kind];
        let H264::StapA(group) = read(&alone).unwrap() else {
            panic!("expected STAP-A")
        };
        assert_eq!(group.units().count(), 0);
    }
}

#[test]
fn a_fragment_can_be_empty_and_receivers_ignore_the_reserved_bit() {
    for reserved in [0, 0x20] {
        for (flags, start, end) in [(0x80, true, false), (0, false, false), (0x40, false, true)] {
            assert_eq!(
                read(&[0x5c, flags | reserved | 1]),
                Ok(H264::FuA {
                    header: 0x41,
                    start,
                    end,
                    data: &[],
                })
            );
        }
    }
    assert_eq!(read(&[28]), Err(Error::H264Header));
    assert_eq!(read(&[28, 0xc5]), Err(Error::H264Fragment));
    for kind in [0, 24, 25, 26, 27, 28, 29, 30, 31] {
        assert_eq!(read(&[28, kind]), Err(Error::H264Type(kind)));
    }
    for kind in [0, 25, 26, 27, 29, 30, 31] {
        assert_eq!(read(&[kind]), Err(Error::H264Type(kind)));
    }
    let mut packet = Packet::new(Header::new(97, 1, 2, 3), &[1]);
    assert_eq!(
        H264::read(&packet, 96),
        Err(Error::UnexpectedPayloadType {
            expected: 96,
            actual: 97
        })
    );
    packet.header.version = 1;
    assert_eq!(H264::read(&packet, 97), Err(Error::Version(1)));
}

#[test]
fn dropped_attempts_retry_the_same_fragment_even_across_sequence_wrap() {
    let nal = [0x65, 1, 2, 3, 4, 5, 6, 7, 8];
    let expected = [
        &[0x7c, 0x85, 1, 2, 3][..],
        &[0x7c, 0x05, 4, 5, 6],
        &[0x7c, 0x45, 7, 8],
    ];
    let mut sender = Sender::new(7, 65534);
    let mut out = Vec::with_capacity(17);
    let allocation = out.as_ptr();
    let mut packets = sender.h264(97, 555, &nal, true, 17).unwrap();
    for ((number, sequence), bytes) in [(0, 65534), (1, 65535), (2, 0)].into_iter().zip(expected) {
        let before = packets.position();
        let first = packets.prepare(&mut out).unwrap().unwrap().bytes().to_vec();
        assert_eq!(packets.position(), before);
        let pending = packets.prepare(&mut out).unwrap().unwrap();
        assert_eq!(pending.bytes(), first);
        assert_eq!(pending.bytes().as_ptr(), allocation);
        assert_eq!(pending.sender().packet_count(), number);
        assert_eq!(pending.sender().octet_count(), number * 5);
        let packet = Packet::decode(&first).unwrap();
        assert_eq!(
            packet.header,
            Header::new(97, sequence, 555, 7).marked(number == 2)
        );
        assert_eq!(packet.payload, bytes);
        pending.sent();
        assert_eq!(packets.position(), [4, 7, 9][number as usize]);
    }
    assert!(packets.prepare(&mut out).unwrap().is_none());
    assert_eq!(sender.next_sequence(), 1);
    assert_eq!(sender.packet_count(), 3);
    assert_eq!(sender.octet_count(), 14);
}

#[test]
fn tiny_budgets_can_still_fit_a_whole_unit() {
    let mut source = Sender::new(0, 1);
    for budget in [0, 12, 13, 14] {
        assert_eq!(
            source
                .h264(96, 1, &[0x67, 1, 2], false, budget)
                .unwrap_err(),
            Error::H264Budget(budget)
        );
    }
    assert_eq!(
        source.h264(72, 1, &[1], true, 13).unwrap_err(),
        Error::ReservedPayloadType(72)
    );
    assert_eq!(
        source.h264(128, 1, &[1], true, 13).unwrap_err(),
        Error::PayloadType(128)
    );
    assert_eq!(
        source.h264(96, 1, &[], true, 13).unwrap_err(),
        Error::H264Header
    );
    assert_eq!(
        source.h264(96, 1, &[28], true, 13).unwrap_err(),
        Error::H264Type(28)
    );
    let mut out = Vec::new();
    let mut packets = source.h264(96, 0, &[0x09, 0xf0], false, 14).unwrap();
    let pending = packets.prepare(&mut out).unwrap().unwrap();
    assert_eq!(
        pending.bytes(),
        &[128, 96, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 9, 240]
    );
    pending.sent();
    assert!(packets.prepare(&mut out).unwrap().is_none());
    assert_eq!(source.octet_count(), 2);
}

proptest! {
    #![proptest_config(ProptestConfig {
        rng_seed: RngSeed::Fixed(0x4832_3634_4655_2d41),
        ..ProptestConfig::default()
    })]

    #[test]
    fn any_budget_reconstructs_the_nal_and_only_marks_the_last_packet(
        flags in 0..8_u8, kind in 1..24_u8, body in prop::collection::vec(any::<u8>(), 0..384),
        budget in H264::MIN_DATAGRAM_BYTES..416_u16, last: bool, pts: u32, seq: u16,
    ) {
        let mut nal = vec![flags << 5 | kind];
        nal.extend_from_slice(&body);
        let mut sender = Sender::new(42, seq);
        let mut packets = sender.h264(111, pts, &nal, last, budget).unwrap();
        let mut out = Vec::new();
        let mut reconstructed = Vec::new();
        let mut number = seq;
        let mut octets = 0_u32;
        while let Some(pending) = packets.prepare(&mut out).unwrap() {
            prop_assert!(pending.bytes().len() <= usize::from(budget));
            let packet = Packet::decode(pending.bytes()).unwrap();
            let final_packet = match H264::read(&packet, 111).unwrap() {
                H264::Single(bytes) => {
                    prop_assert!(nal.len() + 12 <= usize::from(budget));
                    reconstructed.extend_from_slice(bytes);
                    true
                }
                H264::FuA { header, start, end, data } => {
                    prop_assert!(nal.len() + 12 > usize::from(budget));
                    prop_assert!(!data.is_empty());
                    prop_assert_eq!(header, nal[0]);
                    prop_assert_eq!(start, reconstructed.is_empty());
                    if start { reconstructed.push(header); }
                    reconstructed.extend_from_slice(data);
                    prop_assert_eq!(end, reconstructed.len() == nal.len());
                    end
                }
                _ => unreachable!(),
            };
            prop_assert_eq!(packet.header, Header::new(111, number, pts, 42).marked(last && final_packet));
            octets += u32::try_from(packet.payload.len()).unwrap();
            number = number.wrapping_add(1);
            pending.sent();
            prop_assert_eq!(packets.position(), reconstructed.len());
        }
        prop_assert_eq!(reconstructed, nal);
        prop_assert_eq!(sender.octet_count(), octets);
        prop_assert_eq!(sender.next_sequence(), number);
    }
}
