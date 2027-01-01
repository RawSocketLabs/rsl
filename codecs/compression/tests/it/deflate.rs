//! Streams without a header.

use std::io::Read;

use compression::deflate::{Decoder, Error};
use compression::{Decompressor, Flush, Progress};
use flate2::Compression;
use flate2::read::{DeflateDecoder, DeflateEncoder};

use crate::random::Random;
use crate::stream::{self, Bits};

/// No test has more output than this.
const MOST: usize = 1 << 24;

/// "hello", as Python's `zlib.compress` makes it, without the header and the checksum.
const HELLO: [u8; 7] = [0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00];

/// What a whole stream stands for.
fn decode(stream: &[u8]) -> Result<Vec<u8>, Error> {
    let mut output = Vec::new();
    Decoder::new(MOST).decompress(stream, &mut output, Flush::Finish)?;
    Ok(output)
}

/// The bytes in which each of these numbers has as many bits as said.
fn bits(numbers: &[(usize, u32)]) -> Vec<u8> {
    let mut bits = Bits::default();
    for &(value, count) in numbers {
        bits.number(value, count);
    }
    bits.bytes
}

/// Text with many repetitions.
fn text() -> Vec<u8> {
    (0..20_000)
        .flat_map(|line: u32| format!("line {line}: {}\n", line * line % 1000).into_bytes())
        .collect()
}

#[test]
fn random_streams() {
    for seed in 0..600 {
        let mut random = Random::new(seed);
        let (stream, expected) = stream::random(&mut random);
        let mut theirs = Vec::new();
        let result = DeflateDecoder::new(&stream[..]).read_to_end(&mut theirs);
        assert!(
            result.is_ok() && theirs == expected,
            "{seed}: a bad test stream"
        );
        assert!(decode(&stream).as_ref() == Ok(&expected), "{seed}");
    }
}

#[test]
fn random_streams_in_pieces() {
    for seed in 0..300 {
        let mut random = Random::new(seed);
        let (mut stream, expected) = stream::random(&mut random);
        let size = stream.len();
        // They are not part of the stream, so none of them may be consumed.
        stream.extend([0xff; 20]);

        let most = 1 + random.below_either(2, 10, 3000);
        let largest = 1 + random.below_either(2, 10, 3000);
        let mut decoder = Decoder::new(most);
        let mut output = Vec::new();
        let mut at = 0;
        while !decoder.is_finished() {
            let end = (at + random.below(largest + 1)).min(stream.len());
            let progress = decoder.decompress(&stream[at..end], &mut output, Flush::None);
            let progress = progress.expect("a good stream");
            assert!(progress.produced <= most, "{seed}");
            assert!(
                progress.consumed == end - at || progress.produced == most || decoder.is_finished(),
                "{seed}: input is left without a reason"
            );
            at += progress.consumed;
        }
        assert_eq!(at, size, "{seed}");
        assert!(output == expected, "{seed}");
        let more = decoder.decompress(&stream[at..], &mut output, Flush::Finish);
        assert_eq!(more, Ok(Progress::default()), "{seed}");
    }
}

#[test]
fn an_output_that_the_caller_changes_between_calls() {
    for seed in 0..300 {
        let mut random = Random::new(seed);
        let (stream, expected) = stream::random(&mut random);
        let mut decoder = Decoder::new(1 + random.below_either(2, 10, 3000));
        let mut all = Vec::new();
        let mut at = 0;
        while !decoder.is_finished() {
            // Other bytes, or none, where the earlier output was.
            let mut output: Vec<u8> = (0..random.below(50)).map(|_| random.byte()).collect();
            let start = output.clone();
            let progress = decoder.decompress(&stream[at..], &mut output, Flush::None);
            at += progress.expect("a good stream").consumed;
            let new = output.strip_prefix(&start[..]);
            all.extend_from_slice(new.expect("what was there stays"));
        }
        assert!(all == expected, "{seed}");
    }
}

#[test]
fn at_least_one_byte_in_each_call() {
    let mut decoder = Decoder::new(0);
    let mut output = Vec::new();
    let mut at = 0;
    for length in 1..=5 {
        let progress = decoder.decompress(&HELLO[at..], &mut output, Flush::Finish);
        at += progress.expect("a good stream").consumed;
        assert_eq!(output, b"hello"[..length]);
    }
}

#[test]
fn what_flate2_makes() {
    let mut random = Random::new(1);
    let noise = (0..100_000).map(|_| random.byte()).collect();
    for (name, bytes) in [
        ("nothing", Vec::new()),
        ("zeros", vec![0; 1_000_000]),
        ("noise", noise),
        ("text", text()),
    ] {
        for level in 0..10 {
            let mut stream = Vec::new();
            let mut encoder = DeflateEncoder::new(&bytes[..], Compression::new(level));
            encoder.read_to_end(&mut stream).expect("memory");
            assert!(decode(&stream).as_ref() == Ok(&bytes), "{name}, {level}");
        }
    }
}

#[test]
fn a_stream_that_is_cut_off() {
    let mut random = Random::new(5);
    let (stream, expected) = stream::random(&mut random);
    assert!(expected.len() > 100, "a stream worth cutting");
    for end in 0..stream.len() {
        assert_eq!(decode(&stream[..end]), Err(Error::Truncated), "{end}");
        let mut decoder = Decoder::new(MOST);
        let mut output = Vec::new();
        let progress = decoder.decompress(&stream[..end], &mut output, Flush::Sync);
        let progress = progress.expect("the start of a good stream");
        assert_eq!(progress.consumed, end);
        assert_eq!(progress.produced, output.len());
        assert!(!decoder.is_finished());
        assert!(expected.starts_with(&output), "{end}");
    }
}

#[test]
fn damaged_streams() {
    let mut finished = 0;
    for seed in 0..3000 {
        let mut random = Random::new(seed);
        let (mut stream, _) = stream::random(&mut random);
        stream.truncate(3000);
        for _ in 0..=random.below(3) {
            let place = random.below(stream.len());
            stream[place] ^= 1 << random.below(8);
        }
        let mut output = Vec::new();
        let mut decoder = Decoder::new(100_000);
        let result = decoder.decompress(&stream, &mut output, Flush::Finish);
        assert!(output.len() <= 100_000, "{seed}");
        if result.is_ok() && decoder.is_finished() {
            finished += 1;
            let mut theirs = Vec::new();
            let result = DeflateDecoder::new(&stream[..]).read_to_end(&mut theirs);
            assert!(result.is_ok() && theirs == output, "{seed}");
        }
    }
    assert!(finished > 100, "only {finished} were compared");
}

#[test]
fn the_ways_to_be_wrong() {
    // A dynamic block starts with 2 in 2 bits after the last-block bit, then 5, 5 and 4 bits that count symbols.
    let dynamic = |literals: usize, distances: usize, sizes: usize| {
        vec![
            (5, 3),
            (literals - 257, 5),
            (distances - 1, 5),
            (sizes - 4, 4_u32),
        ]
    };
    // In the code for lengths, 18 and 1 have one bit each: 18 is 1, and 1 is 0. They come third and last.
    let ones_and_zeros = |literals, distances| {
        let mut numbers = dynamic(literals, distances, 18);
        numbers.extend([(0, 6), (1, 3), (0, 42), (1, 3)]);
        numbers
    };
    let with = |mut start: Vec<(usize, u32)>, rest: &[(usize, u32)]| {
        start.extend_from_slice(rest);
        bits(&start)
    };
    let zeros = |count: usize| [(1, 1), (count - 11, 7)];

    let cases = [
        ("the reserved type", bits(&[(7, 3)]), Error::BlockType),
        (
            "a stored length without its copy",
            bits(&[(1, 8), (5, 16), (5, 16)]),
            Error::StoredLength,
        ),
        (
            "287 literals",
            with(dynamic(287, 1, 4), &[]),
            Error::TooManySymbols,
        ),
        (
            "31 distances",
            with(dynamic(257, 31, 4), &[]),
            Error::TooManySymbols,
        ),
        (
            "a code for lengths with too many symbols",
            with(dynamic(257, 1, 4), &[(1, 3), (1, 3), (1, 3), (0, 3)]),
            Error::Code,
        ),
        (
            "a code for lengths with a gap",
            with(dynamic(257, 1, 4), &[(1, 3), (0, 9)]),
            Error::Code,
        ),
        (
            "no code for lengths",
            with(dynamic(257, 1, 4), &[(0, 12)]),
            Error::Code,
        ),
        (
            "a repeated length at the start",
            // 16 has the bit 0, and 17 the bit 1.
            with(dynamic(257, 1, 4), &[(1, 3), (1, 3), (0, 6), (0, 3)]),
            Error::Repeat,
        ),
        (
            "one zero past the last symbol",
            with(ones_and_zeros(257, 1), &[zeros(138), zeros(121)].concat()),
            Error::Repeat,
        ),
        (
            "no symbol for the end",
            with(
                ones_and_zeros(257, 1),
                &[&[(0, 1), (0, 1)][..], &zeros(138), &zeros(118)].concat(),
            ),
            Error::Code,
        ),
        (
            "three distances of one bit",
            // Bytes: 0 and the end.
            with(
                ones_and_zeros(257, 3),
                &[&[(0, 1)][..], &zeros(138), &zeros(117), &[(0, 4)]].concat(),
            ),
            Error::Code,
        ),
        (
            "the length symbol 286",
            // 11000110, the highest bit first.
            bits(&[(3, 3), (0b0110_0011, 8)]),
            Error::Symbol,
        ),
        (
            "the distance symbol 30",
            // A byte, then the length 3 and the distance 11110.
            bits(&[(3, 3), (0b0000_1100, 8), (0b100_0000, 7), (0b01111, 5)]),
            Error::Symbol,
        ),
        (
            "a distance to before the start",
            // A byte, then the length 3 and the distance 2.
            bits(&[(3, 3), (0b0000_1100, 8), (0b100_0000, 7), (0b10000, 5)]),
            Error::Distance,
        ),
    ];
    for (name, mut stream, error) in cases {
        // So that none of them just ends too early.
        stream.extend([0; 8]);
        assert_eq!(decode(&stream), Err(error), "{name}");
    }
}

#[test]
fn a_single_distance_has_no_second_one() {
    // Bytes: 0 has 2 bits, 256 has 1, 257 has 2. The only distance has one bit, which is 0.
    let start = |distance_bit| {
        let mut numbers = vec![(5, 3), (1, 5), (0, 5), (14, 4)];
        // 18, 1 and 2 have 1, 2 and 2 bits: 0, 10 and 11.
        numbers.extend([(0, 6), (1, 3), (0, 36), (2, 3), (0, 3), (2, 3)]);
        numbers.extend([
            (3, 2),
            (0, 1),
            (127, 7),
            (0, 1),
            (106, 7),
            (1, 2),
            (3, 2),
            (1, 2),
        ]);
        // The byte 0, the length 3, the distance and the end.
        numbers.extend([(1, 2), (3, 2), (distance_bit, 1), (0, 1)]);
        bits(&numbers)
    };
    assert_eq!(decode(&start(0)), Ok(vec![0; 4]));
    let mut other = start(1);
    other.extend([0; 8]);
    assert_eq!(decode(&other), Err(Error::Symbol));
}

#[test]
fn a_code_with_a_single_symbol() {
    // Only the symbol for the end has a length, and only the distance 1.
    let block = |end: (usize, u32), distance: (usize, u32), rest: (usize, u32)| {
        let mut numbers = vec![(5, 3), (0, 5), (0, 5), (14, 4)];
        // 18, 1 and 2 have 1, 2 and 2 bits: 0, 10 and 11.
        numbers.extend([(0, 6), (1, 3), (0, 36), (2, 3), (0, 3), (2, 3)]);
        numbers.extend([(0, 1), (127, 7), (0, 1), (107, 7), end, distance, rest]);
        let mut stream = bits(&numbers);
        stream.extend([0; 8]);
        decode(&stream)
    };
    let one = (0b01, 2);
    let two = (0b11, 2);
    assert_eq!(block(one, one, (0, 1)), Ok(Vec::new()));
    assert_eq!(block(one, one, (1, 1)), Err(Error::Symbol));
    // A code can only leave bits without a symbol if it has a single one, of one bit.
    assert_eq!(block(two, one, (0, 2)), Err(Error::Code));
    assert_eq!(block(one, two, (0, 1)), Err(Error::Code));
}

#[test]
fn a_reset_forgets_the_output() {
    // The length 3 and the distance 1, at the start.
    let bad = bits(&[(3, 3), (0b100_0000, 7), (0, 5), (0, 7)]);
    let mut decoder = Decoder::new(MOST);
    let mut output = Vec::new();
    let result = decoder.decompress(&HELLO, &mut output, Flush::Finish);
    assert!(result.is_ok());
    decoder.reset();
    let result = decoder.decompress(&bad, &mut output, Flush::Finish);
    assert_eq!(result, Err(Error::Distance));

    // The byte 0, then the length 258 and the distance 1, of which 9 bytes fit.
    let long = bits(&[(3, 3), (0b0000_1100, 8), (0b1010_0011, 8), (0, 5), (0, 7)]);
    let mut decoder = Decoder::new(10);
    output.clear();
    let result = decoder.decompress(&long, &mut output, Flush::Finish);
    assert!(result.is_ok());
    assert_eq!(output, [0; 10]);
    decoder.reset();
    let result = decoder.decompress(&HELLO, &mut output, Flush::Finish);
    assert!(result.is_ok());
    assert_eq!(output[10..], b"hello"[..]);
}

#[test]
fn a_stream_does_not_go_on_after_its_end_was_declared() {
    let mut decoder = Decoder::new(MOST);
    let mut output = Vec::new();
    for part in [&HELLO[..4], &HELLO[4..]] {
        let result = decoder.decompress(part, &mut output, Flush::Finish);
        assert_eq!(result, Err(Error::Truncated));
    }
}

#[test]
fn a_failure_stays_until_the_reset() {
    let mut decoder = Decoder::new(MOST);
    let mut output = Vec::new();
    let mut bad = Bits::default();
    bad.stored(false, b"good", &mut Random::new(1));
    bad.number(7, 3);
    for _ in 0..2 {
        let result = decoder.decompress(&bad.bytes, &mut output, Flush::None);
        assert_eq!(result, Err(Error::BlockType));
        assert_eq!(output, b"good");
    }
    decoder.reset();
    decoder
        .decompress(&HELLO, &mut output, Flush::Finish)
        .expect("a good stream");
    assert_eq!(output, b"goodhello");
}

#[test]
fn what_is_in_the_output_already_is_not_repeated() {
    // The length 3 and the distance 1, at the start.
    let stream = bits(&[(3, 3), (0b100_0000, 7), (0, 5), (0, 7)]);
    let mut output = b"other".to_vec();
    let result = Decoder::new(MOST).decompress(&stream, &mut output, Flush::Finish);
    assert_eq!(result, Err(Error::Distance));
}
