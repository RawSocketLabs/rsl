//! Sound from packets. `../clips/README.md` says where they are from.

use std::iter;
use std::ops::Range;

use media_opus::{Block, Decoder, Error, Head};

const MIXED: Clip = Clip {
    packets: include_bytes!("../clips/mixed.bit"),
    samples: include_bytes!("../clips/mixed.pcm"),
};
const RANDOM: Clip = Clip {
    packets: include_bytes!("../clips/random.bit"),
    samples: include_bytes!("../clips/random.pcm"),
};
const SPEECH: Clip = Clip {
    packets: include_bytes!("../clips/speech.bit"),
    samples: include_bytes!("../clips/speech.pcm"),
};
const RANDOM_SPEECH: Clip = Clip {
    packets: include_bytes!("../clips/random-speech.bit"),
    samples: include_bytes!("../clips/random-speech.pcm"),
};

/// 20 ms of silence for two channels.
const SILENCE: &[u8] = &[0xFC, 0xFF, 0xFE];
const SILENCE_FRAME: &[u8] = &[0xFF, 0xFE];

/// The size of a step of 16-bit samples.
const STEP: f32 = 1.0 / 32768.0;

struct Clip {
    packets: &'static [u8],
    samples: &'static [u8],
}

impl Clip {
    /// Each packet, and the final range after it.
    fn packets(&self) -> impl Iterator<Item = (&'static [u8], u32)> {
        let mut rest = self.packets;
        iter::from_fn(move || {
            let (size, after) = rest.split_first_chunk()?;
            let (range, after) = after.split_first_chunk().unwrap();
            let size = usize::try_from(u32::from_be_bytes(*size)).unwrap();
            let (packet, after) = after.split_at(size);
            rest = after;
            Some((packet, u32::from_be_bytes(*range)))
        })
    }

    /// What libopus decodes, with left and right in turn.
    fn samples(&self) -> Vec<f32> {
        let (samples, _) = self.samples.as_chunks();
        let samples = samples.iter().map(|bytes| i16::from_le_bytes(*bytes));
        samples.map(|sample| f32::from(sample) * STEP).collect()
    }

    fn check(&self) {
        let mut decoder = Decoder::new(&Head::stereo());
        let mut block = Block::new();
        let expected = self.samples();
        let mut rest = &expected[..];
        for (number, (packet, range)) in self.packets().enumerate() {
            decoder.decode(packet, &mut block).unwrap();
            assert_eq!(decoder.final_range(), range, "packet {number}");
            let expected;
            (expected, rest) = rest.split_at(2 * block.len());
            for (index, expected) in expected.as_chunks::<2>().0.iter().enumerate() {
                for (channel, expected) in block.channels().zip(expected) {
                    let distance = (channel[index] - expected).abs();
                    assert!(distance < STEP, "packet {number}, {index}: {distance}");
                }
            }
        }
        assert_eq!(rest, []);
    }
}

/// Makes the same packets as `opuscheck.py` does.
struct Random(u32);

impl Random {
    /// A number below this.
    fn below(&mut self, end: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 16) % end
    }

    /// One or two frames of the same size, which are of one of these kinds.
    fn packet(&mut self, kinds: &Range<u32>) -> Vec<u8> {
        let count = kinds.end - kinds.start;
        let first = 8 * kinds.start + 4 * self.below(2 * count) + self.below(2);
        let most = [9, 50, 636][self.below(3) as usize];
        let size = 4 + 2 * self.below(most);
        let bytes = (0..size).map(|_| self.below(256));
        let bytes = iter::once(first).chain(bytes);
        bytes.map(|byte| byte.try_into().unwrap()).collect()
    }
}

/// A number that is most likely another one if any of what it is made from is.
struct Digest(u64);

impl Digest {
    /// FNV-1a.
    const fn new() -> Self {
        Self(0xCBF2_9CE4_8422_2325)
    }

    fn add(&mut self, number: u32) {
        for byte in number.to_le_bytes() {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3);
        }
    }
}

/// Decodes all of these, and gives the samples of each channel.
fn decode<'a>(head: &Head, packets: impl IntoIterator<Item = &'a [u8]>) -> Vec<Vec<f32>> {
    let mut decoder = Decoder::new(head);
    let mut block = Block::new();
    let mut channels = vec![Vec::new(); head.channels().into()];
    for packet in packets {
        decoder.decode(packet, &mut block).unwrap();
        assert_eq!(block.channels().len(), channels.len());
        for (all, channel) in channels.iter_mut().zip(block.channels()) {
            all.extend(channel);
        }
    }
    channels
}

fn assert_near(one: &[f32], other: &[f32]) {
    assert_eq!(one.len(), other.len());
    for (index, (one, other)) in one.iter().zip(other).enumerate() {
        assert!((one - other).abs() < STEP, "{index}: {one} and {other}");
    }
}

/// A header with one stream, whose two channels go to these.
fn head(outputs: &[u8], gain: i16) -> Head {
    let mut bytes = b"OpusHead\x01".to_vec();
    bytes.extend([outputs.len().try_into().unwrap(), 0, 0, 0, 0, 0, 0]);
    bytes.extend(gain.to_le_bytes());
    bytes.extend([255, 1, 1]);
    bytes.extend(outputs);
    Head::read(&bytes).unwrap()
}

#[test]
fn frames_of_all_lengths_decode_to_what_libopus_does() {
    MIXED.check();
}

#[test]
fn random_packets_decode_to_what_libopus_does() {
    RANDOM.check();
}

#[test]
fn speech_decodes_to_what_libopus_does() {
    SPEECH.check();
}

#[test]
fn random_speech_decodes_to_what_libopus_does() {
    RANDOM_SPEECH.check();
}

/// Thousands of packets that depend on one another, each with one or two frames of random bytes.
///
/// The clips are too short to use all of the tables. This returns digests of the final ranges, which have to be those
/// of libopus 1.6, and of the samples. The latter are what this crate had when `opuscheck.py` found its samples to be
/// close to those of libopus, on 2026-12-28. If they change on purpose, run that again.
fn digests(head: &Head, count: usize, kinds: &Range<u32>) -> (u64, u64) {
    let mut decoder = Decoder::new(head);
    let mut block = Block::new();
    let mut ranges = Digest::new();
    let mut samples = Digest::new();
    let mut random = Random(1);
    for _ in 0..count {
        decoder.decode(&random.packet(kinds), &mut block).unwrap();
        ranges.add(decoder.final_range());
        for sample in block.channels().flatten() {
            samples.add(sample.to_bits());
        }
    }
    (ranges.0, samples.0)
}

#[test]
fn many_random_packets_decode_as_they_did_when_checked() {
    let expected = (11_612_530_842_026_398_872, 3_594_700_251_898_862_520);
    assert_eq!(digests(&Head::stereo(), 3000, &(16..32)), expected);
}

#[test]
fn much_random_speech_decodes_as_it_did_when_checked() {
    let speech = 0..12;
    let expected = (13_697_065_576_739_471_677, 4_151_350_333_748_652_935);
    assert_eq!(digests(&Head::stereo(), 1000, &speech), expected);
    // For this, only the middle of the two channels is decoded.
    let expected = (13_697_065_576_739_471_677, 5_459_192_352_031_853_822);
    assert_eq!(digests(&Head::mono(), 1000, &speech), expected);
}

/// For CELT, the one is the mean of the other two at every step.
#[test]
fn stereo_is_mixed_for_a_mono_output() {
    let packets = || MIXED.packets().map(|(packet, _)| packet);
    let both = decode(&Head::stereo(), packets());
    let mean: Vec<_> = iter::zip(&both[0], &both[1])
        .map(|(left, right)| f32::midpoint(*left, *right))
        .collect();
    assert_near(&decode(&Head::mono(), packets())[0], &mean);
}

#[test]
fn each_channel_has_the_source_and_the_gain_of_the_header() {
    // The latter has frames of CELT in its packets of SILK.
    for clip in [MIXED, RANDOM_SPEECH] {
        let packets = || clip.packets().map(|(packet, _)| packet);
        let both = decode(&Head::stereo(), packets());

        // 6.02 dB are about twice as loud, and the gain has 256 steps for each decibel.
        let gain = 10_f32.powf(1541.0 / 256.0 / 20.0);
        let mapped = decode(&head(&[1, 255, 0, 1], 1541), packets());
        let [left, right] = [&both[0], &both[1]].map(|channel| -> Vec<_> {
            let louder = channel.iter().map(|sample| gain * sample);
            louder.collect()
        });
        assert_near(&mapped[0], &right);
        assert!(mapped[1].iter().all(|sample| *sample == 0.0));
        assert_near(&mapped[2], &left);
        assert_near(&mapped[3], &right);
    }
}

#[test]
fn frames_of_one_packet_decode_like_those_of_several() {
    let mut frames = Vec::new();
    let mut packets = Vec::new();
    let [one, other] = [0, 1].map(|index| MIXED.packets().nth(index).unwrap().0);
    assert_eq!(one[0], other[0]);
    for packet in [one, other] {
        packets.push(packet);
        frames.push(&packet[1..]);
    }

    // Two frames that differ in size, of which that of the first is stored.
    let size = frames[0].len();
    let start = if size < 252 {
        vec![one[0] | 2, size.try_into().unwrap()]
    } else {
        let low = 252 + size % 4;
        vec![
            one[0] | 2,
            low.try_into().unwrap(),
            ((size - low) / 4).try_into().unwrap(),
        ]
    };
    let joined = [&start[..], frames[0], frames[1]].concat();
    let head = Head::stereo();
    assert_eq!(decode(&head, [&joined[..]]), decode(&head, packets));

    // The final range is that of the last frame.
    let mut decoder = Decoder::new(&head);
    decoder.decode(&joined, &mut Block::new()).unwrap();
    assert_eq!(decoder.final_range(), MIXED.packets().nth(1).unwrap().1);
}

#[test]
fn silence_is_silent() {
    let mut decoder = Decoder::new(&Head::stereo());
    let mut block = Block::new();
    assert_eq!((decoder.final_range(), block.channels().len()), (0, 0));
    decoder.decode(SILENCE, &mut block).unwrap();
    assert_eq!((block.len(), block.damaged()), (960, 0));
    assert!(block.channels().flatten().all(|sample| *sample == 0.0));
    assert_eq!(block.channel(2), []);
}

/// A packet that is refused does not change anything, so that the next ones sound as if it had not been there.
#[test]
fn what_cannot_be_decoded_yet_is_refused() {
    let refused: [(&[u8], Error); 5] = [
        (&[0x78, 1, 2, 3], Error::Unsupported("hybrid mode")),
        (&[0xFC], Error::Unsupported("empty frames")),
        (&[0xFC, 1], Error::Unsupported("empty frames")),
        // The second of two frames is empty.
        (&[0xFE, 2, 1, 2], Error::Unsupported("empty frames")),
        (&[0xFD, 1, 2, 3], Error::Uneven),
    ];
    for (clip, kind) in [(MIXED, 31), (SPEECH, 1)] {
        let mut plain = Decoder::new(&Head::stereo());
        let mut other = plain.clone();
        let mut expected = Block::new();
        let mut block = Block::new();
        for ((packet, _), (bad, error)) in clip.packets().zip(refused.iter().cycle()) {
            let mut bad = bad.to_vec();
            if *error != Error::Unsupported("hybrid mode") {
                // The others are to be of the same part of the codec as the clip.
                bad[0] = kind * 8 + bad[0] % 8;
            }
            assert_eq!(other.decode(&bad, &mut block), Err(*error));
            assert_eq!(block, expected);
            assert_eq!(other.final_range(), plain.final_range());
            plain.decode(packet, &mut expected).unwrap();
            other.decode(packet, &mut block).unwrap();
            assert_eq!(block, expected);
        }
    }
}

#[test]
fn a_change_between_speech_and_music_is_refused() {
    let [speech, music] = [SPEECH, MIXED].map(|clip| clip.packets().next().unwrap().0);
    for (first, second) in [(speech, music), (music, speech)] {
        let mut decoder = Decoder::new(&Head::stereo());
        let mut block = Block::new();
        decoder.decode(first, &mut block).unwrap();
        let error = Error::Unsupported("a change between SILK and CELT");
        assert_eq!(decoder.decode(second, &mut block), Err(error));
        decoder.decode(first, &mut block).unwrap();
    }
}

/// Encoders leave out the zeros at the end of SILK, so there is no telling.
#[test]
fn speech_that_is_cut_short_is_not_counted_as_damaged() {
    let mut decoder = Decoder::new(&Head::stereo());
    let mut block = Block::new();
    for (packet, _) in SPEECH.packets() {
        decoder
            .decode(&packet[..packet.len() / 2], &mut block)
            .unwrap();
        assert_eq!(block.damaged(), 0);
    }
}

#[test]
fn several_streams_are_refused() {
    let head = Head::read(b"OpusHead\x01\x03\0\0\0\0\0\0\0\0\x01\x02\x01\0\x02\x01").unwrap();
    let mut decoder = Decoder::new(&head);
    let error = decoder.decode(SILENCE, &mut Block::new()).unwrap_err();
    assert_eq!(error, Error::Unsupported("more than one stream"));
}

/// The first packet was found by trying random ones. One of its shapes has a number that is larger than the last that
/// stands for any.
#[test]
fn damage_is_counted() {
    const DAMAGED: &[u8] = &[
        0xE0, 0x51, 0xC3, 0xB9, 0xA6, 0x68, 0x9D, 0x8A, 0x0B, 0x36, 0xFA,
    ];
    let mut decoder = Decoder::new(&Head::stereo());
    let mut block = Block::new();
    decoder.decode(DAMAGED, &mut block).unwrap();
    assert_eq!((block.len(), block.damaged()), (120, 120));

    // One sound frame, and one that is damaged.
    let joined = [&[0xE2, 10][..], &DAMAGED[1..], SILENCE_FRAME].concat();
    decoder.decode(&joined, &mut block).unwrap();
    assert_eq!((block.len(), block.damaged()), (240, 120));

    // Two that are.
    let joined = [&[0xE1][..], &DAMAGED[1..], &DAMAGED[1..]].concat();
    decoder.decode(&joined, &mut block).unwrap();
    assert_eq!((block.len(), block.damaged()), (240, 240));

    decoder.decode(SILENCE, &mut block).unwrap();
    assert_eq!(block.damaged(), 0);
}
