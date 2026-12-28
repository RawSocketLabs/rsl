//! Files that ffmpeg made. `../clips/README.md` says how.

use md5::{Digest, Md5};
use media_flac::{Block, Decoder, ErrorKind, Setup};

const STEREO_16: &[u8] = include_bytes!("../clips/stereo16.flac");
const STEREO_24: &[u8] = include_bytes!("../clips/stereo24.flac");
const STEREO_32: &[u8] = include_bytes!("../clips/stereo32.flac");
const SURROUND: &[u8] = include_bytes!("../clips/surround.flac");

/// Decodes all frames, and checks the samples against the checksum that the encoder made of them.
fn check(file: &[u8], rate: u32, bits: u8, channels: u8) {
    let setup = Setup::read(file).unwrap();
    let info = setup.info;
    assert_eq!(
        (info.rate, info.bits, info.channels),
        (rate, bits, channels)
    );

    let mut decoder = Decoder::new(info);
    let mut block = Block::new();
    let mut packet = Block::new();
    let mut bytes = Vec::new();
    let mut samples = 0;
    let mut rest = &file[setup.size..];
    while !rest.is_empty() {
        assert_eq!(decoder.find_frame(rest), Some(0));
        let size = decoder.decode_prefix(rest, &mut block).unwrap();
        decoder.decode_packet(&rest[..size], &mut packet).unwrap();
        assert_eq!(block, packet);
        let header = block.header().unwrap();
        assert_eq!(
            (header.rate, header.bits, header.channels),
            (rate, bits, channels)
        );
        assert_eq!(header.number.position(&info), Some(samples));
        samples += block.len() as u64;
        block.put_md5_input(&mut bytes);
        rest = &rest[size..];
    }
    assert_eq!(info.samples, Some(samples));
    assert_eq!(info.md5.unwrap()[..], Md5::digest(&bytes)[..]);
}

#[test]
fn all_sample_sizes_decode_to_what_was_encoded() {
    check(STEREO_16, 48_000, 16, 2);
    check(STEREO_24, 48_000, 24, 2);
    check(STEREO_32, 48_000, 32, 2);
}

#[test]
fn six_channels_at_an_odd_rate_decode_to_what_was_encoded() {
    check(SURROUND, 12_340, 16, 6);
}

/// Each frame stands alone, so one that is damaged costs only itself.
#[test]
fn decoding_goes_on_after_a_damaged_frame() {
    let setup = Setup::read(STEREO_16).unwrap();
    let mut decoder = Decoder::new(setup.info);
    let mut block = Block::new();
    let mut file = STEREO_16.to_vec();
    let second = setup.size
        + decoder
            .decode_prefix(&file[setup.size..], &mut block)
            .unwrap();
    let third = second + decoder.decode_prefix(&file[second..], &mut block).unwrap();
    let lost = *block.header().unwrap();
    decoder.decode_prefix(&file[third..], &mut block).unwrap();
    let after = block.clone();

    file[third - 3] ^= 0x10;
    let error = decoder
        .decode_prefix(&file[second..], &mut block)
        .unwrap_err();
    assert_eq!(error.frame, Some(lost));
    assert!(block.is_empty());

    let mut at = second;
    loop {
        at += 1;
        at += decoder.find_frame(&file[at..]).unwrap();
        if decoder.decode_prefix(&file[at..], &mut block).is_ok() {
            break;
        }
    }
    assert_eq!((at, block), (third, after));
}

/// A reader that has only the start of a frame is told to get more, at whatever byte it stops.
#[test]
fn the_start_of_a_frame_is_short() {
    let setup = Setup::read(STEREO_24).unwrap();
    let mut decoder = Decoder::new(setup.info);
    let mut block = Block::new();
    let frames = &STEREO_24[setup.size..];
    let size = decoder.decode_prefix(frames, &mut block).unwrap();
    for end in 0..size {
        let error = decoder
            .decode_prefix(&frames[..end], &mut block)
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Short, "with {end} bytes");
        assert!(block.is_empty());
    }
}
