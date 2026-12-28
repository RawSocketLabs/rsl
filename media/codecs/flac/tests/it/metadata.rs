//! What comes before the frames.

use media_flac::{BlockKind, ChannelMask, ErrorKind, MetadataBlock, Setup, StreamInfo};

/// A stream of 44.1 kHz with two channels of 16 bits, as in appendix D.1.
const INFO: [u8; 34] = [
    0x10, 0, 0x10, 0, 0, 0, 0x0F, 0, 0, 0x0F, 0x0A, 0xC4, 0x42, 0xF0, 0, 0, 0, 1, 0x3E, 0x84, 0xB4,
    0x18, 0x07, 0xDC, 0x69, 0x03, 0x07, 0x58, 0x6A, 0x3D, 0xAD, 0x1A, 0x2E, 0x0F,
];

/// A setup with these blocks, of which the first byte of the header is given.
fn setup(blocks: &[(u8, &[u8])]) -> Vec<u8> {
    let mut bytes = b"fLaC".to_vec();
    for (first, content) in blocks {
        bytes.push(*first);
        bytes.extend(&u32::try_from(content.len()).unwrap().to_be_bytes()[1..]);
        bytes.extend(*content);
    }
    bytes
}

/// A comment block with these fields.
fn comments(fields: &[&str]) -> Vec<u8> {
    let size = |size: usize| u32::try_from(size).unwrap().to_le_bytes();
    let mut bytes = size(4).to_vec();
    bytes.extend(b"test");
    bytes.extend(size(fields.len()));
    for field in fields {
        bytes.extend(size(field.len()));
        bytes.extend(field.as_bytes());
    }
    bytes
}

#[test]
fn the_stream_info_is_read() {
    let info = StreamInfo::read(&INFO).unwrap();
    assert_eq!((info.min_block, info.max_block), (4096, 4096));
    assert_eq!((info.min_frame, info.max_frame), (Some(15), Some(15)));
    assert_eq!((info.rate, info.channels, info.bits), (44_100, 2, 16));
    assert_eq!(info.samples, Some(1));
    assert_eq!(info.md5.unwrap()[..2], [0x3E, 0x84]);
}

#[test]
fn zero_means_unknown() {
    let mut bytes = INFO;
    bytes[4..10].fill(0);
    bytes[17..].fill(0);
    let info = StreamInfo::read(&bytes).unwrap();
    assert_eq!((info.min_frame, info.max_frame), (None, None));
    assert_eq!((info.samples, info.md5), (None, None));
}

#[test]
fn a_stream_info_that_can_not_be_is_refused() {
    let with = |at: usize, value: &[u8]| {
        let mut bytes = INFO;
        bytes[at..at + value.len()].copy_from_slice(value);
        StreamInfo::read(&bytes)
    };
    let sizes = Err(ErrorKind::Value("block sizes of the stream"));
    assert_eq!(with(0, &[0, 15, 0, 16]), sizes);
    assert_eq!(with(0, &[0, 17, 0, 16]), sizes);
    assert!(with(0, &[0, 16, 0, 16]).is_ok());
    // Three bits per sample, and four.
    let bits = Err(ErrorKind::Value("sample size of the stream"));
    assert_eq!(with(12, &[0x42, 0x20]), bits);
    assert_eq!(with(12, &[0x42, 0x30]).unwrap().bits, 4);
    let size = Err(ErrorKind::Value("size of the stream info"));
    assert_eq!(StreamInfo::read(&INFO[1..]), size);
}

#[test]
fn a_setup_has_its_blocks_in_order() {
    let mut file = setup(&[(0, &INFO), (1, &[0; 3]), (0x80 + 9, b"xy")]);
    let size = file.len();
    file.extend(b"frames");
    let setup = Setup::read(&file).unwrap();
    assert_eq!(setup.size, size);
    let [padding, reserved] = &setup.blocks[..] else {
        panic!("{:?}", setup.blocks)
    };
    assert_eq!((padding.kind, padding.size), (BlockKind::Padding, 3));
    assert_eq!(reserved.kind, BlockKind::Reserved(9));
    assert_eq!(file[reserved.at..][..reserved.size], *b"xy");
    for end in 0..size {
        assert_eq!(Setup::read(&file[..end]), Err(ErrorKind::Short), "{end}");
    }
}

#[test]
fn a_setup_starts_with_its_only_stream_info() {
    let order = Err(ErrorKind::Value("order of the metadata blocks"));
    assert_eq!(Setup::read(&setup(&[(1, &[]), (0x80, &INFO)])), order);
    assert_eq!(Setup::read(&setup(&[(0, &INFO), (0x80, &INFO)])), order);
    assert_eq!(Setup::read(&setup(&[(0x81, &[])])), order);
    let kind = Err(ErrorKind::Value("kind of a metadata block"));
    assert_eq!(Setup::read(&setup(&[(0, &INFO), (0xFF, &[])])), kind);
    assert_eq!(Setup::read(b"fLaX"), Err(ErrorKind::NoStart));
    assert_eq!(Setup::read(b"ID3"), Err(ErrorKind::NoStart));
}

/// The examples of section 8.6.2, and what it says about zeros and case.
#[test]
fn the_channel_mask_is_found() {
    let read = |field: &str| ChannelMask::read(&comments(&["TITLE=Test", field, "x"]));
    let name = "WAVEFORMATEXTENSIBLE_CHANNEL_MASK";
    for (value, mask) in [
        ("0x8", 0x8),
        ("0x5003", 0x5003),
        ("0x12104", 0x12104),
        ("0x0008", 0x8),
        ("0X3f", 0x3F),
        ("0x0", 0),
    ] {
        let expected = Ok(Some(ChannelMask(mask)));
        assert_eq!(read(&format!("{name}={value}")), expected, "{value}");
        let lower = name.to_lowercase();
        assert_eq!(read(&format!("{lower}={value}")), expected, "{value}");
    }
    assert_eq!(read("ARTIST=Test"), Ok(None));
    assert_eq!(read(&format!("{name}S=0x8")), Ok(None));
    for value in ["", "3", "0x", "0x+3", "0x3 ", "0x100000000"] {
        let wrong = Err(ErrorKind::Value("channel mask"));
        assert_eq!(read(&format!("{name}={value}")), wrong, "{value}");
    }
}

#[test]
fn comments_that_end_too_early_are_short() {
    let bytes = comments(&["TITLE=Test"]);
    for end in 0..bytes.len() {
        let read = ChannelMask::read(&bytes[..end]);
        assert_eq!(read, Err(ErrorKind::Short), "{end}");
    }
    // Four billion fields, of which there is none.
    let read = ChannelMask::read(b"\0\0\0\0\xFF\xFF\xFF\xFF");
    assert_eq!(read, Err(ErrorKind::Short));
}

/// Goes from header to header without looking at what is between.
#[test]
fn blocks_are_found_without_their_content() {
    let file = setup(&[(0, &INFO), (6, &[7; 300]), (0x84, b"xy")]);
    let mut at = Setup::MARKER.len();
    let mut found = Vec::new();
    loop {
        let header = *file[at..].first_chunk().unwrap();
        let (block, is_last) = MetadataBlock::read(header, at).unwrap();
        at = block.at + block.size;
        found.push(block);
        if is_last {
            break;
        }
    }
    assert_eq!(at, file.len());
    assert_eq!(found[0].kind, BlockKind::StreamInfo);
    assert_eq!(found[1..], Setup::read(&file).unwrap().blocks);
}

/// Table 16, with the bits of table 8. Front left, right and center, LFE, back left and right, back center, side
/// left and right are bits 0 to 5 and 8 to 10.
#[test]
fn every_number_of_channels_has_usual_speakers() {
    let speakers: [&[u32]; 8] = [
        &[2],
        &[0, 1],
        &[0, 1, 2],
        &[0, 1, 4, 5],
        &[0, 1, 2, 9, 10],
        &[0, 1, 2, 3, 9, 10],
        &[0, 1, 2, 3, 8, 9, 10],
        &[0, 1, 2, 3, 4, 5, 9, 10],
    ];
    for (channels, bits) in (1..).zip(speakers) {
        let mask = bits.iter().map(|bit| 1 << bit).sum();
        assert_eq!(ChannelMask::usual(channels), Some(ChannelMask(mask)));
    }
    assert_eq!(ChannelMask::usual(0), None);
    assert_eq!(ChannelMask::usual(9), None);
}
