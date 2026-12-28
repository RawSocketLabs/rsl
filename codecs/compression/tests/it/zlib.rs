//! Streams with a header and a checksum.

use std::error::Error as _;
use std::io::Read;

use compression::zlib::{Decoder, Error};
use compression::{Decompressor, Flush, deflate};
use flate2::Compression;
use flate2::read::ZlibEncoder;

/// "hello", as Python's `zlib.compress` makes it.
const HELLO: [u8; 13] = [
    0x78, 0x9c, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00, 0x06, 0x2c, 0x02, 0x15,
];

/// `HELLO` with another byte in one place.
fn hello_with(place: usize, byte: u8) -> [u8; 13] {
    let mut stream = HELLO;
    stream[place] = byte;
    stream
}

#[test]
fn a_whole_stream() {
    // Long enough for the sums of the checksum to go over their limit many times.
    for bytes in [Vec::new(), vec![0xff; 200_000]] {
        let mut stream = Vec::new();
        let mut encoder = ZlibEncoder::new(&bytes[..], Compression::best());
        encoder.read_to_end(&mut stream).expect("memory");
        let decoded = Decoder::decode(&stream, bytes.len());
        assert!(decoded.is_ok_and(|decoded| decoded == bytes));
    }
}

#[test]
fn byte_by_byte() {
    let mut decoder = Decoder::new(100);
    let mut output = Vec::new();
    for (place, byte) in HELLO.into_iter().enumerate() {
        assert!(!decoder.is_finished(), "{place}");
        let progress = decoder.decompress(&[byte], &mut output, Flush::None);
        assert_eq!(progress.map(|progress| progress.consumed), Ok(1), "{place}");
    }
    assert!(decoder.is_finished());
    assert_eq!(output, b"hello");
}

#[test]
fn the_ways_to_be_wrong() {
    let deflate = Error::Deflate(deflate::Error::BlockType);
    for (name, stream, error) in [
        ("another method", hello_with(0, 0x77), Error::Header),
        (
            "a window that is too large",
            hello_with(0, 0x88),
            Error::Header,
        ),
        (
            "a header that does not add up",
            hello_with(1, 0x9d),
            Error::Header,
        ),
        ("a dictionary", hello_with(1, 0xbb), Error::Dictionary),
        ("damage", hello_with(2, 0xcf), deflate),
        ("another checksum", hello_with(12, 0x16), Error::Checksum),
    ] {
        assert_eq!(Decoder::decode(&stream, 100), Err(error), "{name}");
    }
    for end in 0..HELLO.len() {
        let result = Decoder::decode(&HELLO[..end], 100);
        assert_eq!(result, Err(Error::Truncated), "{end}");
    }
    assert_eq!(Decoder::decode(&HELLO, 4), Err(Error::TooLong(4)));
    assert_eq!(Decoder::decode(&HELLO, 5).as_deref(), Ok(&b"hello"[..]));
    assert_eq!(Decoder::decode(&HELLO, 0), Err(Error::TooLong(0)));
    let more = [&HELLO[..], &[1, 2]].concat();
    assert_eq!(Decoder::decode(&more, 100), Err(Error::Extra(2)));
    assert!(deflate.source().is_some());
}

#[test]
fn another_stream_after_a_reset() {
    let mut decoder = Decoder::new(100);
    let mut output = Vec::new();
    let bad = hello_with(12, 0x16);
    for _ in 0..2 {
        let result = decoder.decompress(&bad, &mut output, Flush::Finish);
        assert_eq!(result, Err(Error::Checksum));
        assert_eq!(output, b"hello");
    }
    decoder.reset();
    let two = [HELLO, HELLO].concat();
    let progress = decoder.decompress(&two, &mut output, Flush::Finish);
    assert_eq!(progress.map(|progress| progress.consumed), Ok(HELLO.len()));
    assert!(decoder.is_finished());
    assert_eq!(output, b"hellohello");
}

#[test]
fn a_stream_does_not_go_on_after_its_end_was_declared() {
    for end in 0..HELLO.len() {
        let mut decoder = Decoder::new(100);
        let mut output = Vec::new();
        for part in [&HELLO[..end], &HELLO[end..]] {
            let result = decoder.decompress(part, &mut output, Flush::Finish);
            assert_eq!(result, Err(Error::Truncated), "{end}");
        }
    }
}
