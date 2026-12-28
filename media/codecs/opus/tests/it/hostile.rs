//! Bytes that no encoder would write.

use std::ops::Range;

use media_opus::{Block, Decoder, Head, Output, Packet};
use proptest::prelude::*;

use crate::streams::delimited;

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

/// Packets with one frame of these kinds, some of them with bytes that are all the same.
fn any_frame(kinds: Range<u8>) -> impl Strategy<Value = Vec<u8>> {
    let bytes = prop_oneof![
        prop::collection::vec(any::<u8>(), 2..40),
        prop::collection::vec(any::<u8>(), 2..=Packet::MOST_BYTES),
        (any::<u8>(), 2..=Packet::MOST_BYTES).prop_map(|(byte, size)| vec![byte; size]),
    ];
    let start =
        (kinds, any::<bool>()).prop_map(|(kind, is_stereo)| kind * 8 + u8::from(is_stereo) * 4);
    (start, bytes).prop_map(|(start, bytes)| [&[start][..], &bytes].concat())
}

/// A few packets of all three modes, some of them with a frame that is empty.
fn any_frames() -> impl Strategy<Value = Vec<Vec<u8>>> {
    let empty = any_frame(0..32).prop_map(|packet| packet[..1].to_vec());
    // Those of SILK, of hybrid mode and of CELT are equally likely.
    let packet = prop_oneof![
        2 => any_frame(0..12),
        2 => any_frame(12..16),
        2 => any_frame(16..32),
        1 => empty,
    ];
    prop::collection::vec(packet, 1..12)
}

proptest! {
    #[test]
    fn any_frames_make_sound(packets in any_frames(), is_mono: bool) {
        let head = if is_mono { Head::mono() } else { Head::stereo() };
        let mut decoder = Decoder::new(&head);
        let mut block = Block::new();
        for bytes in packets {
            decoder.decode(&bytes, &mut block).unwrap();
            prop_assert_eq!(Packet::samples_of(&bytes), Ok(u32::try_from(block.len()).unwrap()));
            prop_assert_eq!(block.channels().len(), usize::from(head.channels()));
            prop_assert!(block.channels().flatten().all(|sample| sample.is_finite()));
            prop_assert!(block.damaged() == 0 || block.damaged() == block.len());
            prop_assert_eq!(block.concealed(), if bytes.len() == 1 { block.len() } else { 0 });
        }
    }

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
    fn any_bytes_can_be_packets_of_several_streams(table in any_table(), packets in any_frames(), is_same: bool) {
        let Ok(head) = Head::read(&table) else { return Ok(()) };
        let mut decoder = Decoder::new(&head);
        let mut block = Block::new();
        // Packets that follow one another rarely add up. The same one for all streams does.
        let joined = if is_same {
            let others = usize::from(head.streams()) - 1;
            [delimited(&packets[0]).repeat(others), packets[0].clone()].concat()
        } else {
            packets.concat()
        };
        let result = decoder.decode(&joined, &mut block);
        prop_assert!(result.is_ok() || !is_same);
        let samples = result.map(|()| u32::try_from(block.len()).unwrap());
        prop_assert_eq!(head.samples_of(&joined), samples);
        if result.is_ok() {
            prop_assert_eq!(Packet::samples_of(&joined), samples);
            prop_assert_eq!(block.channels().len(), usize::from(head.channels()));
            prop_assert!(block.channels().flatten().all(|sample| sample.is_finite()));
        } else {
            prop_assert_eq!(&block, &Block::new());
        }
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
