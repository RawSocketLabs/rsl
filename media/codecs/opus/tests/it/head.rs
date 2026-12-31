//! Headers of whole streams.

use media_opus::{Error, Family, Head, Output};

/// A header of this version, with what follows the number of channels, and a table.
fn head(version: u8, channels: u8, family: u8, table: &[u8]) -> Vec<u8> {
    let mut bytes = b"OpusHead".to_vec();
    bytes.extend([version, channels]);
    bytes.extend([0x38, 0x01]);
    bytes.extend([0x44, 0xAC, 0, 0]);
    bytes.extend([0x00, 0xFE]);
    bytes.push(family);
    bytes.extend(table);
    bytes
}

/// A left, right or only channel of a stream.
const fn from(stream: u8, is_right: bool) -> Output {
    Output::Stream { stream, is_right }
}

#[test]
fn the_numbers_are_read() {
    let head = Head::read(&head(1, 2, 0, &[])).unwrap();
    assert_eq!((head.skip, head.input_rate, head.gain), (312, 44_100, -512));
    assert_eq!((head.channels(), head.family()), (2, Family::Stereo));
    assert_eq!((head.streams(), head.pairs()), (1, 1));
    assert!(head.outputs().eq([from(0, false), from(0, true)]));
}

#[test]
fn one_channel_and_two_need_no_table() {
    let mono = Head::read(&head(1, 1, 0, &[])).unwrap();
    assert_eq!((mono.channels(), mono.streams(), mono.pairs()), (1, 1, 0));
    assert!(mono.outputs().eq([from(0, false)]));
    let number = Err(Error::Value("number of channels"));
    assert_eq!(Head::read(&head(1, 0, 0, &[])), number);
    assert_eq!(Head::read(&head(1, 3, 0, &[])), number);

    // The same as those made without a file, but for the numbers.
    for (channels, mut plain) in [(1, Head::mono()), (2, Head::stereo())] {
        (plain.skip, plain.input_rate, plain.gain) = (312, 44_100, -512);
        assert_eq!(Head::read(&head(1, channels, 0, &[])), Ok(plain));
    }
}

/// Six channels as libopus stores them: front and rear are pairs, then the center and the low frequencies.
#[test]
fn a_table_says_where_each_channel_comes_from() {
    let head = Head::read(&head(1, 6, 1, &[4, 2, 0, 4, 1, 2, 3, 5])).unwrap();
    assert_eq!(head.family(), Family::Surround);
    assert_eq!((head.channels(), head.streams(), head.pairs()), (6, 4, 2));
    let outputs = [
        from(0, false),
        from(2, false),
        from(0, true),
        from(1, false),
        from(1, true),
        from(3, false),
    ];
    assert!(head.outputs().eq(outputs));
}

#[test]
fn a_channel_can_be_silent_or_used_twice() {
    let head = Head::read(&head(1, 3, 255, &[1, 0, 0, 255, 0])).unwrap();
    assert_eq!(head.family(), Family::Unknown(255));
    let outputs = [from(0, false), Output::Silence, from(0, false)];
    assert!(head.outputs().eq(outputs));
}

/// Family 2 of RFC 8486 has the same table as RFC 7845. Family 3 has a matrix there, here for one channel from one.
#[test]
fn ambisonics_are_read_unless_they_need_a_matrix() {
    let plain = Head::read(&head(1, 4, 2, &[4, 0, 0, 1, 2, 3])).unwrap();
    assert_eq!((plain.family(), plain.channels()), (Family::Unknown(2), 4));
    let mixed = Head::read(&head(1, 1, 3, &[1, 0, 0xFF, 0x7F]));
    assert_eq!(mixed, Err(Error::Matrix));
}

#[test]
fn a_table_that_can_not_be_is_refused() {
    let read = |family, table: &[u8]| Head::read(&head(1, 1, family, table)).map(|_| ());
    let streams = Err(Error::Value("number of streams"));
    assert_eq!(read(1, &[0, 0, 0]), streams);
    assert_eq!(read(1, &[1, 2, 0]), streams);
    // 255 channels can be told apart, and no more.
    assert_eq!(read(1, &[128, 127, 254]), Ok(()));
    assert_eq!(read(1, &[128, 128, 0]), streams);
    // Channels 0 to 2 are decoded, and 3 is not.
    assert_eq!(read(1, &[2, 1, 2]), Ok(()));
    let source = Err(Error::Value("source of a channel"));
    assert_eq!(read(1, &[2, 1, 3]), source);
    assert_eq!(read(1, &[2, 1, 254]), source);
    assert_eq!(read(1, &[2, 1]), Err(Error::Short));
    assert_eq!(read(1, &[2]), Err(Error::Short));
}

#[test]
fn speakers_are_at_most_eight() {
    let number = Err(Error::Value("number of channels"));
    let read = |channels: u8, family| {
        let table = [&[1, 0][..], &vec![0; channels.into()]].concat();
        Head::read(&head(1, channels, family, &table)).map(|head| head.channels())
    };
    assert_eq!(read(8, 1), Ok(8));
    assert_eq!(read(9, 1), number);
    assert_eq!(read(0, 1), number);
    assert_eq!(read(255, 255), Ok(255));
    assert_eq!(read(9, 2), Ok(9));
    assert_eq!(read(0, 2), number);
}

/// Section 5.1: only the high four bits stand for something incompatible, and only later versions can add to it.
#[test]
fn later_versions_can_have_more_in_them() {
    for version in [0, 1] {
        assert!(Head::read(&head(version, 2, 0, &[])).is_ok());
        assert_eq!(
            Head::read(&head(version, 2, 0, &[1, 2])),
            Err(Error::Extra(2))
        );
    }
    let known = Head::read(&head(1, 2, 0, &[]));
    assert_eq!(Head::read(&head(2, 2, 0, &[1, 2])), known);
    assert_eq!(Head::read(&head(15, 2, 0, &[1, 2])), known);
    let unknown = Error::Version(16);
    assert_eq!(Head::read(&head(16, 2, 0, &[])), Err(unknown));
    assert_eq!(unknown.to_string(), "unknown version 16 of the header");
    let extra = Head::read(&head(1, 1, 1, &[1, 0, 0, 7]));
    assert_eq!(extra, Err(Error::Extra(1)));
}

#[test]
fn a_header_has_to_be_whole() {
    let whole = head(1, 2, 1, &[1, 1, 0, 1]);
    assert!(Head::read(&whole).is_ok());
    for size in 0..whole.len() {
        assert_eq!(Head::read(&whole[..size]), Err(Error::Short), "{size}");
    }
    assert_eq!(Head::read(b"OpusTags"), Err(Error::NoStart));
    assert_eq!(Head::read(b"Ov"), Err(Error::NoStart));
}

#[test]
fn the_version_one_header_keeps_the_channel_mapping_and_gain() {
    for bytes in [
        head(1, 1, 0, &[]),
        head(1, 2, 0, &[]),
        head(1, 3, 1, &[2, 1, 0, 2, 1]),
        head(1, 4, 255, &[2, 1, 2, 1, 255, 0]),
    ] {
        assert_eq!(Head::read(&bytes).unwrap().write(), bytes);
    }
    let extended = head(2, 2, 0, &[1, 2, 3]);
    assert_eq!(Head::read(&extended).unwrap().write(), head(1, 2, 0, &[]));
}
