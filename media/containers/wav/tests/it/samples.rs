//! What samples become, and what is not taken.

use media_wav::{Format, Layout, WriteError};
use proptest::prelude::*;

/// A file with samples of this size.
fn layout(channels: u16, bits: u8) -> Layout {
    let format = Format {
        rate: 48_000,
        channels,
        bits,
        speakers: None,
    };
    Layout::new(format, 0).expect("possible")
}

/// The bytes of these samples of one channel.
fn mono(bits: u8, samples: &[i32]) -> Vec<u8> {
    let mut output = Vec::new();
    let layout = layout(1, bits);
    layout.put([samples], &mut output).expect("fits");
    output
}

#[test]
fn small_samples_have_128_in_the_middle() {
    assert_eq!(mono(8, &[-128, -1, 0, 1, 127]), [0, 127, 128, 129, 255]);
    assert_eq!(mono(4, &[-8, -1, 0, 1, 7]), [0x00, 0x70, 0x80, 0x90, 0xF0]);
    assert_eq!(mono(1, &[-1, 0]), [0x00, 0x80]);
}

#[test]
fn larger_samples_have_a_sign_and_the_lowest_byte_first() {
    let [low, high] = [-0x1234, 0x1234];
    assert_eq!(mono(16, &[low, high]), [0xCC, 0xED, 0x34, 0x12]);
    let [low, high] = [-0x12_3456, 0x12_3456];
    assert_eq!(mono(24, &[low, high]), [0xAA, 0xCB, 0xED, 0x56, 0x34, 0x12]);
    assert_eq!(mono(32, &[0x1234_5678]), [0x78, 0x56, 0x34, 0x12]);
    assert_eq!(mono(32, &[i32::MIN]), [0, 0, 0, 0x80]);
}

#[test]
fn samples_that_do_not_fill_their_bytes_leave_the_lowest_bits() {
    assert_eq!(
        mono(12, &[0x123, -1, -0x800]),
        [0x30, 0x12, 0xF0, 0xFF, 0x00, 0x80]
    );
    assert_eq!(mono(9, &[1, -0x100]), [0x80, 0x00, 0x00, 0x80]);
    assert_eq!(mono(20, &[0x1_2345]), [0x50, 0x34, 0x12]);
    assert_eq!(mono(31, &[1]), [2, 0, 0, 0]);
}

#[test]
fn channels_take_turns() {
    let mut output = vec![0xAB];
    let channels: [&[i32]; 3] = [&[1, 4], &[2, 5], &[3, 6]];
    layout(3, 16).put(channels, &mut output).expect("fits");
    assert_eq!(output, [0xAB, 1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0]);
}

#[test]
fn silence_is_the_middle() {
    for (bits, expected) in [(5, 0x80), (8, 0x80), (9, 0), (16, 0), (32, 0)] {
        let mut output = vec![1];
        layout(2, bits).put_silence(3, &mut output).expect("fits");
        let zeros = [0; 3];
        let mut same = vec![1];
        layout(2, bits)
            .put([&zeros[..], &zeros], &mut same)
            .expect("fits");
        assert_eq!(output, same, "{bits} bits");
        assert_eq!(output[1], expected, "{bits} bits");
    }
    for samples in [usize::MAX / 4, usize::MAX / 2, usize::MAX / 9] {
        let mut output = vec![1];
        let too_long = layout(2, 16).put_silence(samples, &mut output);
        assert_eq!((too_long, output), (Err(WriteError::TooLong), vec![1]));
    }
}

#[test]
fn what_does_not_fit_leaves_the_output_as_it_was() {
    let [one, two]: [&[i32]; 2] = [&[1], &[1, 2]];
    for (channels, error) in [
        (vec![], WriteError::Channels),
        (vec![one], WriteError::Channels),
        (vec![one, one, one], WriteError::Channels),
        (vec![one, two], WriteError::Uneven(1)),
        (vec![two, one], WriteError::Uneven(1)),
        (vec![two, &[1, 0x8000]], WriteError::Range(1)),
        (vec![&[-0x8001], one], WriteError::Range(0)),
    ] {
        let mut output = vec![7];
        let result = layout(2, 16).put(channels.clone(), &mut output);
        assert_eq!((result, output), (Err(error), vec![7]), "{channels:?}");
    }
}

#[test]
fn no_samples_are_no_bytes() {
    assert_eq!(mono(16, &[]), []);
}

/// Reads a sample as the specifications of 1991 say, apart from how the crate writes it.
fn read(bytes: &[u8], bits: u8) -> i64 {
    let value = bytes
        .iter()
        .rev()
        .fold(0, |value, &byte| value * 256 + i64::from(byte));
    let steps = 1_i64 << (bytes.len() * 8);
    let value = match bytes.len() {
        1 => value - 128,
        _ if value >= steps / 2 => value - steps,
        _ => value,
    };
    let unused = 1_i64 << (bytes.len() * 8 - usize::from(bits));
    assert_eq!(value % unused, 0, "the bits that are not used are 0");
    value / unused
}

proptest! {
    #[test]
    fn every_sample_can_be_read_again(
        bits in 1_u8..=32,
        channels in 1_u16..=9,
        samples in prop::collection::vec(any::<i32>(), 0..200),
    ) {
        let samples: Vec<i32> = samples.iter().map(|sample| sample >> (32 - bits)).collect();
        let len = samples.len() / usize::from(channels);
        // With no samples there still has to be a slice for each channel.
        let parts = (0..usize::from(channels)).map(|index| &samples[index * len..][..len]);
        let mut output = Vec::new();
        layout(channels, bits).put(parts, &mut output).expect("fits");
        let size = usize::from(bits.div_ceil(8));
        prop_assert_eq!(output.len(), len * usize::from(channels) * size);
        for (index, bytes) in output.chunks(size).enumerate() {
            let (at, channel) = (index / usize::from(channels), index % usize::from(channels));
            prop_assert_eq!(read(bytes, bits), i64::from(samples[channel * len + at]));
        }
    }

    #[test]
    fn a_sample_is_refused_only_if_it_does_not_fit(bits in 1_u8..=32, sample in any::<i32>(), shift in 0_u32..32) {
        let sample = sample >> shift;
        let limit = 1_i64 << (bits - 1);
        let fits = (-limit..limit).contains(&i64::from(sample));
        let result = layout(1, bits).put([&[sample][..]], &mut Vec::new());
        prop_assert_eq!(result.is_ok(), fits);
    }

    #[test]
    fn no_format_or_length_panics(
        rate in any::<u32>(),
        channels in any::<u16>(),
        bits in any::<u8>(),
        speakers in any::<Option<u32>>(),
        samples in any::<u64>(),
    ) {
        for (rate, bits, samples) in [(rate, bits, samples), (rate % 200_000, bits % 40, samples >> 20)] {
            let format = Format { rate, channels: channels % 40, bits, speakers };
            if let Ok(layout) = Layout::new(format, samples) {
                let start = layout.start();
                let size = u64::from(format.channels) * u64::from(bits.div_ceil(8)) * samples;
                prop_assert_eq!(layout.size() - size, (start.len() + layout.end().len()) as u64);
            }
        }
    }
}
