//! Packets that have one packet for each of several streams.

use std::iter;

use media_opus::{Block, Decoder, Error, Head, Output, Packet};

use crate::decoder::{Clip, HYBRID_KINDS, KINDS, Random, SPEECH_KINDS, STEP};

/// Six channels, encoded by libopus.
const SURROUND: Clip = Clip {
    packets: include_bytes!("../clips/surround.bit"),
    samples: include_bytes!("../clips/surround.pcm"),
};
const SURROUND_HEAD: &[u8] = include_bytes!("../clips/surround.head");

/// 20 ms for one channel, with the size in front that all packets but the last need.
const FIRST: &[u8] = &[0xF8, 2, 0xFF, 0xFE];

/// The same as the last packet.
const LAST: &[u8] = &[0xF8, 0xFF, 0xFE];

/// A header with this many streams, how many of them have two channels, and a source for each channel.
fn head(streams: u8, pairs: u8, outputs: &[u8]) -> Head {
    with_gain(0, [255, streams, pairs], outputs)
}

/// One with a gain, in 256ths of a decibel. `family` is that and how many streams and pairs there are.
fn with_gain(gain: i16, family: [u8; 3], outputs: &[u8]) -> Head {
    let mut bytes = b"OpusHead\x01".to_vec();
    bytes.push(outputs.len().try_into().unwrap());
    bytes.extend([0; 6]);
    bytes.extend(gain.to_le_bytes());
    bytes.extend(family);
    bytes.extend(outputs);
    Head::read(&bytes).unwrap()
}

/// How the size of a frame is written (section 3.2.1).
fn size(frame: &[u8]) -> Vec<u8> {
    let len = frame.len();
    let parts = if len < 252 {
        vec![len]
    } else {
        let first = 252 + len % 4;
        vec![first, (len - first) / 4]
    };
    parts
        .into_iter()
        .map(|part| part.try_into().unwrap())
        .collect()
}

/// A packet of [`Random`], with the size that all but the last need.
pub(crate) fn delimited(packet: &[u8]) -> Vec<u8> {
    let (first, frames) = packet.split_at(1);
    let count = if first[0] % 2 == 0 { 1 } else { 2 };
    let frame = &frames[..frames.len() / count];
    [first, &size(frame), frames].concat()
}

/// Checks that a decoder for all streams has the same samples and numbers as one for each stream.
fn assert_like_alone(head: &Head, all: &mut Decoder, alone: &mut [Decoder], packets: &[Vec<u8>]) {
    let (last, first) = packets.split_last().unwrap();
    let mut joined: Vec<u8> = first.iter().flat_map(|packet| delimited(packet)).collect();
    joined.extend(last);
    let mut block = Block::new();
    all.decode(&joined, &mut block).unwrap();

    let mut blocks = Vec::new();
    for (decoder, packet) in iter::zip(&mut *alone, packets) {
        let mut block = Block::new();
        decoder.decode(packet, &mut block).unwrap();
        blocks.push(block);
    }
    for (channel, output) in block.channels().zip(head.outputs()) {
        match output {
            Output::Stream { stream, is_right } => {
                let expected = blocks[usize::from(stream)].channel(is_right.into());
                assert!(channel == expected, "stream {stream}");
            }
            Output::Silence => assert!(channel.iter().all(|sample| *sample == 0.0)),
        }
    }
    let range = alone.iter().map(Decoder::final_range);
    assert_eq!(all.final_range(), range.fold(0, |all, range| all ^ range));
    assert_eq!(block.damaged(), most(&blocks, Block::damaged));
    assert_eq!(block.concealed(), most(&blocks, Block::concealed));
}

fn most(blocks: &[Block], count: fn(&Block) -> usize) -> usize {
    blocks.iter().map(count).max().unwrap()
}

#[test]
fn six_channels_decode_to_what_libopus_does() {
    let head = Head::read(SURROUND_HEAD).unwrap();
    assert_eq!((head.channels(), head.streams(), head.pairs()), (6, 4, 2));
    SURROUND.check(&head, STEP);
}

/// Two streams of two channels and three of one, whose channels are in no order. One is there twice, one is silent, and
/// one that was decoded is not played. The gain is for all of them.
#[test]
fn each_stream_decodes_as_if_it_was_alone() {
    const GAIN: i16 = -700;
    let head = with_gain(GAIN, [255, 5, 2], &[6, 1, 255, 0, 3, 4, 2, 1]);
    let kinds = [&SPEECH_KINDS[..], &HYBRID_KINDS, &KINDS].concat();
    let mut all = Decoder::new(&head);
    let mut alone: Vec<_> = (0..5)
        .map(|index| {
            Decoder::new(&if index < 2 {
                with_gain(GAIN, [255, 1, 1], &[0, 1])
            } else {
                with_gain(GAIN, [255, 1, 0], &[0])
            })
        })
        .collect();
    let mut random = Random(3);
    let mut mixed_lengths = 0;
    for _ in 0..100 {
        let mut packets = vec![random.packet(&kinds, true)];
        while packets.len() < alone.len() {
            // They have to last equally long, but can have frames of different lengths.
            let packet = random.packet(&kinds, true);
            if Packet::samples_of(&packet) == Packet::samples_of(&packets[0]) {
                packets.push(packet);
            }
        }
        let lengths = packets
            .iter()
            .map(|packet| Packet::read(packet).unwrap().frame_samples());
        let (shortest, longest) = (lengths.clone().min(), lengths.max());
        mixed_lengths += usize::from(shortest != longest);
        assert_like_alone(&head, &mut all, &mut alone, &packets);
    }
    assert!(mixed_lengths > 25, "{mixed_lengths}");
}

/// What a packet has in front of the size, the size, and what follows.
type Row<'a> = (&'a [u8], &'a [u8], &'a [&'a [u8]]);

/// Figures 25 to 29 of RFC 6716. In front of the first frame, each packet has one size more than when it is alone.
#[test]
fn all_kinds_of_packets_can_have_their_size() {
    let mut random = Random(5);
    let mut frame = |len: usize| -> Vec<u8> {
        let bytes = iter::repeat_with(|| random.below(256).try_into().unwrap());
        bytes.take(len).collect()
    };
    // The second one needs two bytes for its size.
    let [one, other] = [&frame(40)[..], &frame(301)];
    let [one_size, other_size] = [&size(one)[..], &size(other)];
    assert_eq!(other_size, [253, 12]);
    let padding = &[0; 256][..];

    let table: [Row; 10] = [
        (&[0xF8], one_size, &[one]),
        (&[0xF8], other_size, &[other]),
        (&[0xF8], &[0], &[]),
        (&[0xF9], one_size, &[one, one]),
        (&[&[0xFA], one_size].concat(), other_size, &[one, other]),
        (&[0xFB, 3], one_size, &[one, one, one]),
        (&[0xFB, 0x42, 2], other_size, &[other, other, &padding[..2]]),
        (
            &[&[0xFB, 0x82], other_size].concat(),
            one_size,
            &[other, one],
        ),
        (
            &[&[0xFB, 0xC3, 255, 2], other_size, one_size].concat(),
            one_size,
            &[other, one, one, padding],
        ),
        (&[0xFB, 0x81], one_size, &[one]),
    ];
    for (start, size, rest) in table {
        let rest = rest.concat();
        let alone = [start, &rest].concat();
        let joined = [start, size, &rest, &alone].concat();
        let mut expected = Block::new();
        let mut block = Block::new();
        Decoder::new(&Head::mono())
            .decode(&alone, &mut expected)
            .unwrap();
        let mut decoder = Decoder::new(&head(2, 0, &[0, 1]));
        decoder.decode(&joined, &mut block).unwrap();
        assert_eq!(block.channel(0), expected.channel(0), "{start:?}");
        assert_eq!(block.channel(1), expected.channel(0), "{start:?}");
        // There is too little without the second packet, and without the last byte of the first.
        let shorter = decoder.decode(&joined[..start.len() + size.len() + rest.len()], &mut block);
        assert_eq!(shorter, Err(Error::Short), "{start:?}");
        if !rest.is_empty() {
            let shorter = &joined[..start.len() + size.len() + rest.len() - 1];
            assert_eq!(
                decoder.decode(shorter, &mut block),
                Err(Error::Short),
                "{start:?}"
            );
        }
    }
}

/// If the packet of one stream can't be read, none is decoded, and the next ones sound as if it had not been there.
#[test]
fn what_is_refused_changes_no_stream() {
    let two_frames: &[u8] = &[0xF9, 0xFF, 0xFE, 0xFF, 0xFE];
    let longer_first: &[u8] = &[0xF9, 2, 0xFF, 0xFE, 0xFF, 0xFE];
    let table: [(&[&[u8]], Error); 9] = [
        (&[], Error::Short),
        // The second or the third stream has none.
        (&[FIRST], Error::Short),
        (&[FIRST, FIRST], Error::Short),
        // A size without its second byte.
        (&[FIRST, &[0xF8, 252]], Error::Short),
        (&[FIRST, FIRST, &[0xF9, 1, 2, 3]], Error::Uneven),
        (&[FIRST, FIRST, &[0xF8; 1277]], Error::LargeFrame(1276)),
        (&[FIRST, FIRST, two_frames], Error::UnequalPackets),
        (&[longer_first, FIRST, LAST], Error::UnequalPackets),
        (
            &[FIRST, &[0xFB, 0, 0], LAST],
            Error::Value("number of frames"),
        ),
    ];
    let head = head(3, 0, &[0, 1, 2]);
    let mut random = Random(7);
    for (packets, error) in table {
        let mut plain = Decoder::new(&head);
        let mut other = plain.clone();
        for _ in 0..3 {
            let mut expected = Block::new();
            let mut block = Block::new();
            let packet = random.packet(&KINDS, false);
            let packet = [&delimited(&packet)[..], &delimited(&packet), &packet].concat();
            plain.decode(&packet, &mut expected).unwrap();
            other.decode(&packet, &mut block).unwrap();
            assert_eq!(block, expected);
            assert_eq!(other.decode(&packets.concat(), &mut block), Err(error));
            assert_eq!(head.samples_of(&packets.concat()), Err(error));
            assert_eq!(block, expected);
            assert_eq!(other.final_range(), plain.final_range());
        }
    }
}

/// The documentation says how to stand in for a packet that got lost.
#[test]
fn a_lost_packet_needs_a_size_for_all_but_the_last_stream() {
    let mut decoder = Decoder::new(&head(2, 1, &[0, 2, 1]));
    let mut block = Block::new();
    decoder.decode(&[0xFC, 0, 0xFC], &mut block).unwrap();
    assert_eq!((block.len(), block.concealed()), (960, 960));
}

/// This is as much work as a small packet can make.
#[test]
fn as_many_streams_as_there_can_be() {
    let outputs: Vec<u8> = (0..255).collect();
    let mut decoder = Decoder::new(&head(255, 0, &outputs));
    let mut block = Block::new();
    let packet = [&FIRST.repeat(254)[..], LAST].concat();
    decoder.decode(&packet, &mut block).unwrap();
    assert_eq!((block.channels().len(), block.len()), (255, 960));
    // 48 empty frames for each.
    let mut packet = [0xE3, 48, 0].repeat(255);
    packet.pop();
    decoder.decode(&packet, &mut block).unwrap();
    assert_eq!((block.len(), block.concealed()), (5760, 5760));
}
