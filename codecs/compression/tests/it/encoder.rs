//! What the encoders make, decoded by flate2 and by the crate itself.

use std::convert::Infallible;
use std::io::Read;

use compression::deflate::{Decoder, Encoder};
use compression::{Compressor, Decompressor, Flush, Progress, zlib};
use flate2::Compression;
use flate2::bufread::DeflateDecoder;
use flate2::read::DeflateEncoder;

use crate::random::Random;

/// How far back a repetition can start.
const WINDOW: usize = 32_768;

/// What an empty stored block looks like after the byte in which it starts.
const EMPTY: [u8; 4] = [0x00, 0x00, 0xff, 0xff];

/// What a whole stream stands for.
fn decode(stream: &[u8], most: usize) -> Vec<u8> {
    let mut theirs = Vec::new();
    let mut decoder = DeflateDecoder::new(stream);
    decoder.read_to_end(&mut theirs).expect("a stream");
    assert_eq!(decoder.total_in(), stream.len() as u64);

    let mut ours = Vec::new();
    let mut decoder = Decoder::new(most + 1);
    let progress = decoder.decompress(stream, &mut ours, Flush::Finish);
    let consumed = progress.map(|progress| progress.consumed);
    assert_eq!(consumed, Ok(stream.len()));
    assert!(decoder.is_finished());
    assert!(ours == theirs);
    ours
}

/// A call that takes all of the input.
fn compress(encoder: &mut Encoder, input: &[u8], output: &mut Vec<u8>, flush: Flush) {
    let start = output.len();
    let Ok(progress) = encoder.compress(input, output, flush);
    let expected = Progress {
        consumed: input.len(),
        produced: output.len() - start,
    };
    assert_eq!(progress, expected);
}

/// Bytes of many kinds, one after another.
fn bytes(random: &mut Random, most: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    let end = random.below_either(4, most, 300);
    while bytes.len() < end {
        let count = 1 + random.below_either(6, 40_000, 300);
        match random.below(5) {
            0 => bytes.extend((0..count).map(|_| random.byte())),
            1 => {
                let byte = random.byte();
                bytes.extend((0..count).map(|_| byte));
            }
            2 => bytes.extend((0..count).map(|_| b"aab c"[random.below(5)])),
            // Each half as often as the one before it, which makes for long codes.
            3 => {
                let symbol =
                    |random: &mut Random| (0..60).take_while(|_| !random.once_in(2)).count();
                bytes.extend((0..count).map(|_| symbol(random).to_le_bytes()[0]));
            }
            _ => {
                // Around as far back as can be, or anywhere.
                let back = if random.once_in(2) {
                    WINDOW - 3 + random.below(6)
                } else {
                    1 + random.below(WINDOW)
                };
                for _ in 0..count.min(1_000) {
                    let byte = bytes.len().checked_sub(back).map(|place| bytes[place]);
                    bytes.push(byte.unwrap_or(7));
                }
            }
        }
    }
    bytes.truncate(end);
    bytes
}

#[test]
fn anything_comes_back() {
    let mut random = Random::new(1);
    for round in 0..400 {
        let bytes = bytes(&mut random, 300_000);
        assert!(
            decode(&Encoder::encode(&bytes), bytes.len()) == bytes,
            "{round}"
        );
    }
}

#[test]
fn pieces_make_the_same_stream() {
    let mut random = Random::new(2);
    for round in 0..200 {
        let bytes = bytes(&mut random, 300_000);
        let mut encoder = Encoder::new();
        let mut stream = Vec::new();
        let mut rest = &bytes[..];
        while !rest.is_empty() {
            let count = rest.len().min(random.below_either(3, 150_000, 2_000));
            let (part, more) = rest.split_at(count);
            compress(&mut encoder, part, &mut stream, Flush::None);
            rest = more;
        }
        compress(&mut encoder, &[], &mut stream, Flush::Finish);
        assert!(stream == Encoder::encode(&bytes), "{round}");
    }
}

/// RFC 7692 and others rely on where a flush ends.
#[test]
fn a_flush_writes_everything() {
    let mut random = Random::new(3);
    for round in 0..200 {
        let mut encoder = Encoder::new();
        let mut decoder = Decoder::new(1 << 20);
        let mut bytes = Vec::new();
        let mut output = Vec::new();
        let mut all = Vec::new();
        // Even if there is nothing.
        compress(&mut encoder, &[], &mut all, Flush::Sync);
        assert_eq!(all, [&[0x00], &EMPTY[..]].concat());
        assert!(decoder.decompress(&all, &mut output, Flush::Sync).is_ok());
        for _ in 0..=random.below(20) {
            let part = self::bytes(&mut random, 50_000);
            let mut stream = Vec::new();
            compress(&mut encoder, &part, &mut stream, Flush::Sync);
            assert!(stream.ends_with(&EMPTY), "{round}");
            let progress = decoder.decompress(&stream, &mut output, Flush::Sync);
            assert_eq!(progress.map(|progress| progress.consumed), Ok(stream.len()));
            bytes.extend(part);
            assert!(output == bytes, "{round}");
            all.extend(stream);
        }
        compress(&mut encoder, &[], &mut all, Flush::Finish);
        assert!(decode(&all, bytes.len()) == bytes, "{round}");
    }
}

/// These are the bytes that Python's zlib makes, except for the repeated byte. That is one less, put down by hand.
#[test]
fn short_streams() {
    let hello = [0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00];
    assert_eq!(Encoder::encode(b""), [0x03, 0x00]);
    assert_eq!(Encoder::encode(b"hello"), hello);
    assert_eq!(Encoder::encode(&[b'a'; 10]), [0x4b, 0x84, 0x03, 0x00]);
    let checked = [&[0x78, 0x9c][..], &hello, &[0x06, 0x2c, 0x02, 0x15]].concat();
    assert_eq!(zlib::Encoder::encode(b"hello"), checked);
    let nothing = [0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01];
    assert_eq!(zlib::Encoder::encode(b""), nothing);
}

#[test]
fn streams_are_short() {
    let theirs = |bytes: &[u8]| {
        let mut stream = Vec::new();
        let mut encoder = DeflateEncoder::new(bytes, Compression::default());
        encoder.read_to_end(&mut stream).expect("memory");
        stream.len()
    };
    let mut random = Random::new(4);
    let text = include_bytes!("deflate.rs").repeat(3);
    let text = [&text[..], include_bytes!("stream.rs")].concat();
    // A picture whose lines were taken from each other: small numbers around zero.
    let picture: Vec<u8> = (0..200_000)
        .map(|_| [0, 0, 0, 1, 1, 255, 2, 254][random.below(8)])
        .collect();
    for (name, bytes) in [("text", &text), ("picture", &picture)] {
        let (ours, theirs) = (Encoder::encode(bytes).len(), theirs(bytes));
        assert!(ours * 100 <= theirs * 101, "{name}: {ours}, {theirs}");
    }
    // The longest repetitions, at the shortest distance, take two bits each.
    let ours = Encoder::encode(&vec![0; 258_000]).len();
    assert!(ours < 300, "{ours}");
    // Five bytes for every 32,768 items, at the most.
    let noise: Vec<u8> = (0..200_000).map(|_| random.byte()).collect();
    let ours = Encoder::encode(&noise).len();
    assert!(ours <= noise.len() + 5 * 7, "{ours}");
    // The second half is as far back as it can be found.
    let twice = noise[..30_000].repeat(2);
    let ours = Encoder::encode(&twice).len();
    assert!(ours < 31_000, "{ours}");
}

/// Compresses, stops in the middle and starts again.
fn check_reset<E>(mut encoder: E, encode: impl Fn(&[u8]) -> Vec<u8>)
where
    E: Compressor<Error = Infallible>,
{
    let text = b"hello, hello, hello";
    let expected = encode(text);
    let mut stream = Vec::new();
    for flush in [Flush::Finish, Flush::None, Flush::Sync, Flush::Finish] {
        let length = stream.len();
        let Ok(progress) = encoder.compress(text, &mut stream, flush);
        let is_first = length == 0;
        assert_eq!(progress.consumed, if is_first { text.len() } else { 0 });
        assert_eq!(progress.produced, stream.len() - length);
    }
    assert_eq!(stream, expected);

    // From the end, and from where there is text to repeat, a block that was started, and part of a byte.
    for is_started in [false, true] {
        encoder.reset();
        if is_started {
            let before: Vec<u8> = (0..20_000_u32).flat_map(u32::to_le_bytes).collect();
            let before = [&before[..], text].concat();
            let Ok(_) = encoder.compress(&before, &mut Vec::new(), Flush::None);
            encoder.reset();
        }
        let mut stream = Vec::new();
        for byte in text {
            let Ok(progress) = encoder.compress(&[*byte], &mut stream, Flush::None);
            assert_eq!(progress.consumed, 1);
        }
        let Ok(_) = encoder.compress(&[], &mut stream, Flush::Finish);
        assert_eq!(stream, expected, "{is_started}");
    }
}

#[test]
fn a_reset_forgets_everything() {
    check_reset(Encoder::new(), Encoder::encode);
    check_reset(zlib::Encoder::new(), zlib::Encoder::encode);
}
