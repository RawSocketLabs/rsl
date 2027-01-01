//! Recover complete NAL units without crossing a gap or source change.

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use rtp::{Error, H264Assembler, Header, Packet, Sender};

fn packet(seq: u16, payload: &[u8]) -> Packet<'_> {
    Packet::new(Header::new(96, seq, 8, 1), payload)
}

fn start(receiver: &mut H264Assembler) {
    let units = receiver.push(&packet(7, &[0x7c, 0x85, 1])).unwrap();
    assert!(!units.interrupted());
    assert_eq!(units.count(), 0);
}

#[test]
fn sequence_wrap_empty_data_damage_and_marker_are_independent() {
    let mut receiver = H264Assembler::new(96, 2);
    let mut first = packet(u16::MAX, &[0x7c, 0xa5]);
    first.header.marker = true;
    assert_eq!(receiver.push(&first).unwrap().next(), None);
    let middle = packet(0, &[0xfc, 5, 123]);
    assert_eq!(receiver.push(&middle).unwrap().next(), None);
    let mut units = receiver.push(&packet(1, &[0x7c, 0x65])).unwrap();
    assert!(!units.interrupted());
    assert_eq!(units.next(), Some(&[0xe5, 123][..]));
    assert_eq!(units.next(), None);
    assert_eq!(units.next(), None);
    assert!(!receiver.reset());

    assert_eq!(receiver.push(&first).unwrap().count(), 0);
    assert!(receiver.reset());
    assert!(!receiver.reset());
    assert_eq!(receiver.push(&middle).unwrap_err(), Error::H264Continuation);
}

#[test]
fn replacing_an_incomplete_unit_reports_loss_and_keeps_the_new_data() {
    let mut receiver = H264Assembler::new(96, 3);
    start(&mut receiver);
    let bytes = [24, 0, 2, 9, 240, 0, 1, 30, 0, 2, 12, 128];
    let mut units = receiver.push(&packet(12, &bytes)).unwrap();
    assert!(units.interrupted());
    assert_eq!(
        units.next().unwrap().as_ptr_range(),
        bytes[3..5].as_ptr_range()
    );
    assert_eq!(units.next(), Some(&bytes[10..]));
    assert_eq!(units.next(), None);
    assert!(!receiver.reset());

    start(&mut receiver);
    let single = [0x41, 128];
    let mut units = receiver.push(&packet(8, &single)).unwrap();
    assert!(units.interrupted());
    assert_eq!(units.next().unwrap().as_ptr(), single.as_ptr());
    assert!(!receiver.reset());

    start(&mut receiver);
    let units = receiver.push(&packet(8, &[0x5c, 0x81, 2])).unwrap();
    assert!(units.interrupted());
    assert_eq!(units.count(), 0);
    let units = receiver.push(&packet(9, &[0x5c, 0x41, 3])).unwrap();
    assert!(!units.interrupted());
    assert!(units.eq([&[0x41, 2, 3][..]]));
}

#[test]
fn a_mismatch_discards_the_whole_partial_unit() {
    let mut receiver = H264Assembler::new(96, 3);
    let tail = &[0x7c, 0x45, 2];
    for wrong in [
        packet(9, tail),
        packet(7, tail),
        packet(8, &[0x5c, 0x45, 2]),
        packet(8, &[0x7c, 0x41, 2]),
        Packet::new(Header::new(96, 8, 9, 1), tail),
        Packet::new(Header::new(96, 8, 8, 2), tail),
    ] {
        start(&mut receiver);
        assert_eq!(receiver.push(&wrong).unwrap_err(), Error::H264Continuation);
        assert_eq!(
            receiver.push(&packet(8, tail)).unwrap_err(),
            Error::H264Continuation
        );
        assert!(!receiver.reset());
    }
    let other = Packet::new(Header::new(97, 8, 8, 1), tail);
    for wrong in [other, packet(8, &[0x7c]), packet(8, &[24, 0])] {
        start(&mut receiver);
        assert!(receiver.push(&wrong).is_err());
        assert!(!receiver.reset());
    }
    for reserved in [&[0][..], &[30], &[31], &[0x7c, 0x5f]] {
        start(&mut receiver);
        let units = receiver.push(&packet(8, reserved)).unwrap();
        assert!(units.interrupted());
        assert_eq!(units.count(), 0);
        assert!(!receiver.reset());
    }
    start(&mut receiver);
    assert!(
        receiver
            .push(&packet(8, tail))
            .unwrap()
            .eq([&[0x65, 1, 2][..]])
    );
}

#[test]
fn enforce_the_limit_including_the_header_before_exposing_any_unit() {
    let mut receiver = H264Assembler::new(96, 2);
    for oversized in [
        &[1, 2, 3][..],
        &[24, 0, 1, 1, 0, 3, 1, 2, 3],
        &[0x7c, 0x85, 1, 2],
        &[0x7c, 0x45, 2],
        &[0x7c, 5, 2],
    ] {
        start(&mut receiver);
        assert_eq!(
            receiver.push(&packet(8, oversized)).unwrap_err(),
            Error::H264Limit(2)
        );
        assert!(!receiver.reset());
    }
    for payload in [&[1][..], &[28, 0x81], &[24, 0, 1, 1]] {
        let mut none = H264Assembler::new(96, 0);
        assert_eq!(
            none.push(&packet(0, payload)).unwrap_err(),
            Error::H264Limit(0)
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        rng_seed: RngSeed::Fixed(0x4655_2d41_6a6f_696e),
        ..ProptestConfig::default()
    })]

    #[test]
    fn sender_to_receiver_preserves_one_whole_unit(
        flags in 0..8_u8, kind in 1..24_u8, body in prop::collection::vec(any::<u8>(), 0..512),
        budget in 15..272_u16, last: bool, pts: u32, seq: u16, ssrc: u32,
    ) {
        let mut nal = vec![flags << 5 | kind];
        nal.extend_from_slice(&body);
        let mut sender = Sender::new(ssrc, seq);
        let mut receiver = H264Assembler::new(97, nal.len());
        let mut packets = sender.h264(97, pts, &nal, last, budget).unwrap();
        let mut out = Vec::new();
        let mut received = false;
        while let Some(pending) = packets.prepare(&mut out).unwrap() {
            prop_assert!(!received);
            let packet = Packet::decode(pending.bytes()).unwrap();
            let mut units = receiver.push(&packet).unwrap();
            prop_assert!(!units.interrupted());
            if let Some(unit) = units.next() {
                prop_assert_eq!(unit, nal.as_slice());
                prop_assert_eq!(units.next(), None);
                received = true;
            }
            pending.sent();
        }
        prop_assert!(received);
        prop_assert!(!receiver.reset());
    }
}
