//! Bytes that no encoder would write.

use media_flac::{Block, ChannelMask, Decoder, ErrorKind, Setup};
use proptest::prelude::*;

use crate::build::{
    BITS_16, BITS_32, Bits, MID_SIDE, MONO, decode, frame, header, simple, subframe, summed,
};

/// Eight channels of 65,535 samples in a few bytes, each of which takes 32 multiplications: the most
/// work and memory that a frame can cause.
#[test]
fn the_most_that_a_small_frame_can_ask_for() {
    let start = header(vec![0xFF, 0xF8, 0x7A, 0x7E, 0, 0xFF, 0xFE]);
    let channel = (0..32).fold(subframe(63), |bits, _| bits.put(-1, 32));
    let channel = (0..32).fold(channel.put(14, 4).put(0, 5), |bits, _| bits.put(0, 15));
    let channel = channel.put(0, 2).put(0, 4).put(15, 4).put(0, 5);
    let body = (0..8).fold(Bits::default(), |bits, _| bits.then(channel.clone()));
    let bytes = frame(start, &body);
    assert!(bytes.len() < 1600);
    let (_, channels) = decode(&bytes).unwrap();
    assert_eq!(channels.len(), 8);
    for channel in channels {
        assert_eq!(channel.len(), 65_535);
        assert_eq!((channel[31], channel[32]), (-1, 0));
    }
}

/// Factors and samples as large as they can be, so that any sum that could overflow does.
#[test]
fn the_largest_sums_do_not_overflow() {
    for (kind, sample) in [(MID_SIDE, -(1_i64 << 32)), (MID_SIDE, (1 << 32) - 1)] {
        let mid = subframe(0).put(0, 32);
        let side = (0..32).fold(subframe(63), |bits, _| bits.put(sample, 33));
        let side = (0..32).fold(side.put(14, 4).put(0, 5), |bits, _| {
            bits.put(-(1 << 14), 15)
        });
        let side = side.put(0, 2).put(0, 4).put(15, 4).put(0, 5);
        let bytes = frame(simple(33, kind, BITS_32), &mid.then(side));
        assert_eq!(decode(&bytes).unwrap_err().kind, ErrorKind::Range(1));
    }
}

/// A Rice code of a few more zeros than 32 bits can count.
#[test]
fn a_code_with_too_many_zeros() {
    let mut start = simple(1, MONO, BITS_16);
    start.extend(subframe(8).put(0, 2).put(0, 4).put(0, 4).bytes());
    let mut bytes = vec![0; start.len() + (1 << 29) + 16];
    bytes[..start.len()].copy_from_slice(&start);
    *bytes.last_mut().unwrap() = 0xFF;
    let error = Decoder::default().decode_packet(&bytes, &mut Block::new());
    assert_eq!(error.unwrap_err().kind, ErrorKind::Value("residual"));
}

/// The start of a header, with any codes for sizes and layout, and small blocks.
fn any_header() -> impl Strategy<Value = Vec<u8>> {
    let code = prop_oneof![Just(6_u8), 0..16_u8];
    let layout = prop_oneof![0..=7_u8, 8..=10_u8];
    let bits = prop_oneof![
        Just(0_u8),
        Just(1),
        Just(2),
        Just(4),
        Just(5),
        Just(6),
        Just(7)
    ];
    (code, 0..12_u8, layout, bits, 0..0x80_u8, any::<u8>()).prop_map(
        |(size, rate, layout, bits, number, samples)| {
            let mut bytes = vec![
                0xFF,
                0xF8,
                size << 4 | rate,
                layout << 4 | bits << 1,
                number,
            ];
            match size {
                6 => bytes.push(samples),
                7 => bytes.extend([0, samples]),
                _ => {}
            }
            header(bytes)
        },
    )
}

/// Decodes the frame in both ways, which have to agree, and checks that every sample is in range.
fn check(decoder: &mut Decoder, bytes: &[u8]) -> Result<(), TestCaseError> {
    let (mut packet, mut prefix) = (Block::new(), Block::new());
    let whole = decoder.decode_packet(bytes, &mut packet);
    prop_assert_eq!(packet.is_empty(), whole.is_err());
    match (whole, decoder.decode_prefix(bytes, &mut prefix)) {
        (Ok(()), Ok(size)) => prop_assert_eq!(size, bytes.len()),
        (Err(whole), Ok(size)) => {
            prop_assert_eq!(whole.kind, ErrorKind::Extra(bytes.len() - size));
        }
        (Err(whole), Err(prefix)) => {
            prop_assert!(whole == prefix || prefix.kind == ErrorKind::TooLong);
        }
        (Ok(()), Err(error)) => prop_assert_eq!(error.kind, ErrorKind::TooLong),
    }
    for block in [packet, prefix] {
        let Some(header) = block.header() else {
            continue;
        };
        let limit = 1_i64 << (header.bits - 1);
        prop_assert_eq!(block.channels().len(), usize::from(header.channels));
        for &sample in block.channels().flatten() {
            prop_assert!((-limit..limit).contains(&i64::from(sample)));
        }
    }
    Ok(())
}

proptest! {
    #[test]
    fn any_frame_with_right_checksums(
        start in any_header(),
        body in proptest::collection::vec(prop_oneof![Just(0_u8), any::<u8>()], 0..300),
    ) {
        let mut bytes = start;
        bytes.extend(body);
        let bytes = summed(bytes);
        let info = Setup::read(include_bytes!("../clips/stereo32.flac")).unwrap().info;
        check(&mut Decoder::default(), &bytes)?;
        check(&mut Decoder::new(info), &bytes)?;
    }

    /// Bits of real frames are changed, and the checksum is made to fit. So most of a frame is sound,
    /// and the damage gets as far as it can.
    #[test]
    fn a_damaged_frame_with_a_right_checksum(
        clip in 0_usize..3,
        changes in proptest::collection::vec(any::<usize>(), 1..4),
    ) {
        let clip: &[u8] = [
            &include_bytes!("../clips/stereo16.flac")[..],
            include_bytes!("../clips/stereo24.flac"),
            include_bytes!("../clips/stereo32.flac"),
        ][clip];
        let setup = Setup::read(clip).unwrap();
        let mut decoder = Decoder::new(setup.info);
        let frames = &clip[setup.size..];
        let size = decoder.decode_prefix(frames, &mut Block::new()).unwrap();
        // The header takes no more than 8 bytes here, and the checksum the last two.
        let mut bytes = frames[..size - 2].to_vec();
        let bits = (bytes.len() - 8) * 8;
        for change in changes {
            let bit = 64 + change % bits;
            bytes[bit / 8] ^= 0x80 >> (bit % 8);
        }
        check(&mut decoder, &summed(bytes))?;
    }

    /// A clip with some bytes changed either decodes to the same or to an error.
    #[test]
    fn a_damaged_frame_is_noticed(at in 0_usize..2000, change in 1..=u8::MAX) {
        let clip = include_bytes!("../clips/stereo24.flac");
        let setup = Setup::read(clip).unwrap();
        let mut decoder = Decoder::new(setup.info);
        let mut block = Block::new();
        let mut frame = clip[setup.size..].to_vec();
        let size = decoder.decode_prefix(&frame, &mut block).unwrap();
        frame.truncate(size);
        frame[at % size] ^= change;
        prop_assert!(decoder.decode_packet(&frame, &mut block).is_err());
        prop_assert!(block.is_empty());
    }

    #[test]
    fn any_metadata(bytes in proptest::collection::vec(any::<u8>(), 0..100)) {
        let mut file = b"fLaC".to_vec();
        file.extend(&bytes);
        let _ = Setup::read(&bytes);
        let _ = Setup::read(&file);
        let _ = ChannelMask::read(&bytes);
        let _ = Decoder::default().find_frame(&bytes);
    }
}
