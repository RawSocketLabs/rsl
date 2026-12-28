//! Bytes that no encoder would write.

use media_opus::{Head, Output, Packet};
use proptest::prelude::*;

/// Packets with a likely start, so that many can be read.
fn any_packet() -> impl Strategy<Value = Vec<u8>> {
    let sizes = prop_oneof![Just(0_u8), 0..8_u8, any::<u8>()];
    let start = (
        any::<u8>(),
        any::<u8>(),
        prop::collection::vec(sizes, 0..60),
    );
    (start, 0..3000_usize).prop_map(|((first, second, sizes), zeros)| {
        [&[first, second][..], &sizes, &vec![0; zeros]].concat()
    })
}

/// Headers with a table that is as long as it says, and mostly with sources that exist.
fn any_table() -> impl Strategy<Value = Vec<u8>> {
    let family = prop_oneof![Just(1_u8), Just(255_u8), any::<u8>()];
    let source = prop_oneof![8 => 0..4_u8, 1 => Just(255_u8)];
    let sources = prop::collection::vec(source, 1..12);
    (family, 1..6_u8, 0..4_u8, sources).prop_map(|(family, streams, pairs, sources)| {
        let channels = u8::try_from(sources.len()).unwrap();
        let start = [1, channels, 0, 0, 0, 0, 0, 0, 0, 0, family, streams, pairs];
        [&b"OpusHead"[..], &start, &sources].concat()
    })
}

proptest! {
    #[test]
    fn a_packet_that_can_be_read_adds_up(bytes in any_packet()) {
        if let Ok(packet) = Packet::read(&bytes) {
            let frames: Vec<_> = packet.frames().collect();
            let samples = frames.len() * usize::from(packet.frame_samples());
            prop_assert_eq!(packet.samples(), u32::try_from(samples).unwrap());
            prop_assert_eq!(Packet::samples_of(&bytes[..2]), Ok(packet.samples()));
            prop_assert!(packet.samples() <= Packet::MOST_SAMPLES);
            prop_assert!(frames.iter().all(|frame| frame.len() <= Packet::MOST_BYTES));
            prop_assert!(frames.concat().len() < bytes.len());
        }
    }

    #[test]
    fn any_bytes_can_be_a_header(rest in prop::collection::vec(any::<u8>(), 0..300)) {
        let bytes = [b"OpusHead\x01", &rest[..]].concat();
        let _ = Head::read(&bytes);
    }

    #[test]
    fn every_channel_has_a_stream_that_is_there(bytes in any_table()) {
        if let Ok(head) = Head::read(&bytes) {
            prop_assert_eq!(head.outputs().len(), usize::from(head.channels()));
            for output in head.outputs() {
                if let Output::Stream { stream, is_right } = output {
                    prop_assert!(stream < head.streams());
                    prop_assert!(!is_right || stream < head.pairs());
                }
            }
        }
    }
}
