//! Sound from packets. `../clips/README.md` says where they are from.

use std::iter;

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
const GAPS: Clip = Clip {
    packets: include_bytes!("../clips/gaps.bit"),
    samples: include_bytes!("../clips/gaps.pcm"),
};
const HYBRID: Clip = Clip {
    packets: include_bytes!("../clips/hybrid.bit"),
    samples: include_bytes!("../clips/hybrid.pcm"),
};
const RANDOM_HYBRID: Clip = Clip {
    packets: include_bytes!("../clips/random-hybrid.bit"),
    samples: include_bytes!("../clips/random-hybrid.pcm"),
};

/// The kinds of frames of SILK, of hybrid mode and of CELT.
pub(crate) const SPEECH_KINDS: [u32; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
pub(crate) const HYBRID_KINDS: [u32; 4] = [12, 13, 14, 15];
pub(crate) const KINDS: [u32; 16] = [
    16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
];

/// 20 ms of silence for two channels.
const SILENCE: &[u8] = &[0xFC, 0xFF, 0xFE];
const SILENCE_FRAME: &[u8] = &[0xFF, 0xFE];

/// The size of a step of 16-bit samples.
pub(crate) const STEP: f32 = 1.0 / 32768.0;

pub(crate) struct Clip {
    pub(crate) packets: &'static [u8],
    pub(crate) samples: &'static [u8],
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

    /// What libopus decodes, with those of all channels in turn.
    fn samples(&self) -> Vec<f32> {
        let (samples, _) = self.samples.as_chunks();
        let samples = samples.iter().map(|bytes| i16::from_le_bytes(*bytes));
        samples.map(|sample| f32::from(sample) * STEP).collect()
    }

    /// Decodes all, and finds every sample less than this away from that of libopus.
    pub(crate) fn check(&self, head: &Head, most: f32) {
        let channels = usize::from(head.channels());
        let mut decoder = Decoder::new(head);
        let mut block = Block::new();
        let expected = self.samples();
        let mut rest = &expected[..];
        for (number, (packet, range)) in self.packets().enumerate() {
            decoder.decode(packet, &mut block).unwrap();
            assert_eq!(decoder.final_range(), range, "packet {number}");
            let expected;
            (expected, rest) = rest.split_at(channels * block.len());
            for (index, expected) in expected.chunks_exact(channels).enumerate() {
                for (channel, expected) in block.channels().zip(expected) {
                    let distance = (channel[index] - expected).abs();
                    assert!(distance < most, "packet {number}, {index}: {distance}");
                }
            }
        }
        assert_eq!(rest, []);
    }
}

/// Makes the same packets as `opuscheck.py` does.
pub(crate) struct Random(pub(crate) u32);

impl Random {
    /// A number below this.
    pub(crate) fn below(&mut self, end: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 16) % end
    }

    /// One or two frames of the same size, which are of one of these kinds. With `has_gaps`, some are empty.
    pub(crate) fn packet(&mut self, kinds: &[u32], has_gaps: bool) -> Vec<u8> {
        let kind = self.below(2 * u32::try_from(kinds.len()).unwrap());
        let first = 8 * kinds[kind as usize / 2] + 4 * (kind % 2) + self.below(2);
        let size = if has_gaps && self.below(4) == 0 {
            0
        } else {
            let most = [9, 50, 636][self.below(3) as usize];
            4 + 2 * self.below(most)
        };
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
    MIXED.check(&Head::stereo(), STEP);
}

#[test]
fn random_packets_decode_to_what_libopus_does() {
    RANDOM.check(&Head::stereo(), STEP);
}

#[test]
fn speech_decodes_to_what_libopus_does() {
    SPEECH.check(&Head::stereo(), STEP);
}

#[test]
fn random_speech_decodes_to_what_libopus_does() {
    RANDOM_SPEECH.check(&Head::stereo(), STEP);
}

/// Also, some packets are empty. What CELT makes up for them depends on the last digits of the samples before, so it is not
/// as close.
#[test]
fn changes_and_gaps_decode_to_what_libopus_does() {
    GAPS.check(&Head::stereo(), 5.0 * STEP);
}

/// This goes from each mode to both others, and has gaps as well.
#[test]
fn hybrid_mode_decodes_to_what_libopus_does() {
    HYBRID.check(&Head::stereo(), 2.0 * STEP);
}

/// One packet is empty where CELT repeats what it had, which is not as close.
#[test]
fn random_packets_of_hybrid_mode_decode_to_what_libopus_does() {
    RANDOM_HYBRID.check(&Head::stereo(), 2.0 * STEP);
}

/// Thousands of packets that depend on one another, each with one or two frames of random bytes.
///
/// The clips are too short to use all of the tables. This returns digests of the final ranges, which have to be those
/// of libopus 1.6, and of the samples. The latter are what this crate had when `opuscheck.py` found its samples to be
/// close to those of libopus, on 2026-12-28. If they change on purpose, run that again.
fn digests(head: &Head, count: usize, kinds: &[u32], has_gaps: bool) -> (u64, u64) {
    let mut decoder = Decoder::new(head);
    let mut block = Block::new();
    let mut ranges = Digest::new();
    let mut samples = Digest::new();
    let mut random = Random(1);
    for _ in 0..count {
        let packet = random.packet(kinds, has_gaps);
        decoder.decode(&packet, &mut block).unwrap();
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
    assert_eq!(digests(&Head::stereo(), 3000, &KINDS, false), expected);
}

#[test]
fn much_random_speech_decodes_as_it_did_when_checked() {
    let expected = (13_697_065_576_739_471_677, 4_151_350_333_748_652_935);
    assert_eq!(
        digests(&Head::stereo(), 1000, &SPEECH_KINDS, false),
        expected
    );
    // For this, only the middle of the two channels is decoded.
    let expected = (13_697_065_576_739_471_677, 5_459_192_352_031_853_822);
    assert_eq!(digests(&Head::mono(), 1000, &SPEECH_KINDS, false), expected);
}

#[test]
fn many_random_packets_of_hybrid_mode_decode_as_they_did_when_checked() {
    let expected = (7_119_327_745_767_513_565, 13_562_589_453_550_829_272);
    assert_eq!(
        digests(&Head::stereo(), 1000, &HYBRID_KINDS, false),
        expected
    );
}

#[test]
fn many_random_changes_and_gaps_decode_as_they_did_when_checked() {
    let kinds = [&SPEECH_KINDS[..], &HYBRID_KINDS, &KINDS].concat();
    let expected = (9_816_125_976_067_638_820, 7_391_490_190_471_287_516);
    assert_eq!(digests(&Head::stereo(), 1000, &kinds, true), expected);
    // Here, the middle has to be made up as well.
    let expected = (9_816_125_976_067_638_820, 17_649_538_734_638_378_867);
    assert_eq!(digests(&Head::mono(), 1000, &kinds, true), expected);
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
    // The second has frames of CELT in its packets of SILK.
    for clip in [MIXED, RANDOM_SPEECH, GAPS, HYBRID, RANDOM_HYBRID] {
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
fn what_is_refused_changes_nothing() {
    let refused: [(&[u8], Error); 2] = [
        (&[], Error::Short),
        // Two frames of the same size.
        (&[0xFD, 1, 2, 3], Error::Uneven),
    ];
    for clip in [MIXED, SPEECH, GAPS, HYBRID] {
        let mut plain = Decoder::new(&Head::stereo());
        let mut other = plain.clone();
        let mut expected = Block::new();
        let mut block = Block::new();
        for ((packet, _), (bad, error)) in clip.packets().zip(refused.iter().cycle()) {
            assert_eq!(other.decode(bad, &mut block), Err(*error));
            assert_eq!(Head::mono().samples_of(bad), Err(*error));
            assert_eq!(block, expected);
            assert_eq!(other.final_range(), plain.final_range());
            plain.decode(packet, &mut expected).unwrap();
            other.decode(packet, &mut block).unwrap();
            assert_eq!(block, expected);
        }
    }
}

#[test]
fn empty_frames_at_the_start_are_silent_and_change_nothing() {
    let mut decoder = Decoder::new(&Head::stereo());
    let mut fresh = decoder.clone();
    let mut block = Block::new();
    // SILK, hybrid mode and CELT, and two frames.
    let packets: [(&[u8], usize); 4] = [
        (&[0x18], 2880),
        (&[0x78], 960),
        (&[0xFC], 960),
        (&[0xE1], 240),
    ];
    for (packet, len) in packets {
        decoder.decode(packet, &mut block).unwrap();
        assert_eq!((block.len(), block.concealed()), (len, len));
        assert!(block.channels().flatten().all(|sample| *sample == 0.0));
    }
    let mut expected = Block::new();
    for (packet, _) in GAPS.packets() {
        decoder.decode(packet, &mut block).unwrap();
        fresh.decode(packet, &mut expected).unwrap();
        assert_eq!(block, expected);
    }
}

#[test]
fn empty_frames_are_counted() {
    let mut decoder = Decoder::new(&Head::stereo());
    let mut block = Block::new();
    let [one, other] = [&[0xFE, 2][..], &[0xFE, 0]].map(|start| [start, SILENCE_FRAME].concat());
    let range = {
        decoder.decode(SILENCE, &mut block).unwrap();
        decoder.final_range()
    };
    assert_ne!(range, 0);

    // The packet, the samples, how many of them are made up, and the range after the last frame.
    let packets: [(&[u8], usize, usize, u32); 5] = [
        (&[0xFC], 960, 960, 0),
        // There is nothing in a single byte either.
        (&[0xFC, 1], 960, 960, 0),
        (SILENCE, 960, 0, range),
        (&one, 1920, 960, 0),
        (&other, 1920, 960, range),
    ];
    for (packet, len, concealed, range) in packets {
        decoder.decode(packet, &mut block).unwrap();
        let counts = (block.len(), block.concealed(), block.damaged());
        assert_eq!(counts, (len, concealed, 0), "{packet:?}");
        assert_eq!(decoder.final_range(), range, "{packet:?}");
    }
}

/// The sound goes on, but not for long.
#[test]
fn a_long_gap_gets_quieter() {
    let peak = |block: &Block| {
        let samples = block.channels().flatten();
        samples.fold(0.0_f32, |peak, sample| peak.max(sample.abs()))
    };
    // The last two packets of the third are of CELT.
    let hybrid = HYBRID.packets().count() - 2;
    for (clip, count) in [(SPEECH, 12), (MIXED, 32), (HYBRID, hybrid)] {
        let mut decoder = Decoder::new(&Head::stereo());
        let mut block = Block::new();
        for (packet, _) in clip.packets().take(count) {
            decoder.decode(packet, &mut block).unwrap();
        }
        let before = peak(&block);
        // 20 ms each.
        let peaks: Vec<_> = (0..50)
            .map(|_| {
                decoder.decode(&[0xFC], &mut block).unwrap();
                peak(&block)
            })
            .collect();
        assert!(peaks[0] > before / 4.0, "{before}, {peaks:?}");
        assert!(peaks[49] < before / 10.0, "{before}, {peaks:?}");
    }
}

/// The third packet is empty, and the last one starts as loud as can be. There, a sample changes its sign in libopus,
/// which puts a click into the first millisecond.
#[test]
fn loud_speech_after_a_gap_does_not_click() {
    let packets: [&[u8]; 4] = [
        &[
            0x18, 0xE3, 0xC2, 0xF9, 0x6C, 0xE0, 0xDC, 0x16, 0xB0, 0xEE, 0xB4, 0x79, 0xDF, 0xB3,
            0xF5, 0x7E, 0x73, 0xD9, 0xA8, 0x8A, 0xA4, 0x22, 0x24, 0xFE, 0xA0, 0xE5, 0xD2, 0xAB,
            0x1D, 0x02, 0x44, 0x97, 0x30, 0x3C, 0xE7, 0xCD, 0x2C, 0x41, 0x72, 0x67, 0xCE, 0xC7,
            0x1E, 0x85, 0x40,
        ],
        &[
            0x18, 0x21, 0x24, 0x1C, 0xC4, 0x93, 0x23, 0x84, 0xF9, 0xD0, 0x46, 0x25, 0x52, 0x00,
            0x6A, 0xE4, 0x3A, 0xA3, 0xF0, 0xB1, 0x15, 0x4B, 0x64, 0xD4, 0x6C, 0x86, 0xDA, 0x5D,
            0x41, 0xF7, 0x9F, 0x32, 0xF6, 0x1C,
        ],
        &[0x00],
        &[
            0x18, 0xEC, 0x86, 0xFA, 0x79, 0x69, 0xC2, 0x45, 0x91, 0xAA, 0xAE, 0x15, 0xE1, 0xE3,
            0x57, 0x08, 0x5C, 0x0E, 0xF6, 0x5C, 0x7C, 0xF0, 0x4C, 0x15, 0x29, 0xD4, 0x68, 0x29,
            0xD4, 0xA4, 0xE6, 0x15, 0x18, 0x27, 0xFB, 0x8E, 0x63, 0x29, 0x15, 0x0C, 0x1D, 0x6E,
            0x05, 0x21, 0x76, 0x22, 0xEB, 0xBA, 0x89, 0x21, 0x4E, 0xED, 0x8E, 0xEA, 0x95, 0xE9,
            0x7F, 0xB0,
        ],
    ];
    let mut decoder = Decoder::new(&Head::mono());
    let mut block = Block::new();
    for packet in packets {
        decoder.decode(packet, &mut block).unwrap();
    }
    let start = &block.channel(0)[..48];
    assert!(start.iter().all(|sample| *sample > 0.9), "{start:?}");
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

/// These packets were found by trying random ones. One of their shapes has a number that is larger than the last that
/// stands for any.
#[test]
fn damage_is_counted() {
    const DAMAGED: &[u8] = &[
        0xE0, 0x51, 0xC3, 0xB9, 0xA6, 0x68, 0x9D, 0x8A, 0x0B, 0x36, 0xFA,
    ];
    const DAMAGED_SPEECH: &[u8] = &[
        0x00, 0x0A, 0x63, 0xE1, 0xFC, 0xFB, 0xB9, 0x3A, 0x28, 0xD7, 0x33, 0x99, 0xA3, 0x91, 0x04,
        0xF4, 0x73, 0x0B, 0x2A, 0x97, 0x60, 0x0B, 0xF4, 0xDA, 0xAC,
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

    // The frame of CELT that comes with one of SILK.
    decoder.decode(DAMAGED_SPEECH, &mut block).unwrap();
    assert_eq!((block.len(), block.damaged()), (480, 480));

    // And this says that such a frame is longer than there are bytes.
    let (too_large, _) = RANDOM_HYBRID.packets().nth(2).unwrap();
    decoder.decode(too_large, &mut block).unwrap();
    assert_eq!((block.len(), block.damaged()), (480, 480));
}
