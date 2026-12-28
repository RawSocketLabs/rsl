//! Frames built bit by bit, for what files seldom have.

use media_flac::{Block, Decoder, Error, ErrorKind, FrameHeader, Number, Setup};

use crate::build::{
    BITS_8, BITS_12, BITS_16, BITS_20, BITS_32, Bits, FIXED, LEFT_SIDE, MID_SIDE, MONO, PLAIN,
    Random, SIDE_RIGHT, decode, frame, header, residual, simple, subframe, verbatim,
};

/// The samples of a frame with one channel.
fn mono(bits: u8, samples: u16, body: &Bits) -> Result<Vec<i32>, ErrorKind> {
    let (_, channels) =
        decode(&frame(simple(samples, MONO, bits), body)).map_err(|error| error.kind)?;
    let [channel] = <[_; 1]>::try_from(channels).unwrap();
    Ok(channel)
}

/// Samples that go up and down without a pattern, all of them within `limit`.
fn noise(count: usize, limit: i64) -> Vec<i64> {
    let mut random = Random(0x2545_F491_4F6C_DD1D);
    (0..count).map(|_| random.pick(-limit..=limit)).collect()
}

/// A residual that is one partition of Rice codes.
fn coded(residual: &[i64], low: u32) -> Bits {
    let start = Bits::default().put(1, 2).put(0, 4).put(i64::from(low), 5);
    residual
        .iter()
        .fold(start, |bits, &value| bits.rice(value, low))
}

fn narrow(samples: &[i64]) -> Vec<i32> {
    samples
        .iter()
        .map(|&sample| i32::try_from(sample).unwrap())
        .collect()
}

#[test]
fn a_constant_is_every_sample() {
    let body = subframe(0).put(-32_768, 16);
    assert_eq!(mono(BITS_16, 5, &body), Ok(vec![-32_768; 5]));
    let body = subframe(0).put(i64::from(i32::MAX), 32);
    assert_eq!(mono(BITS_32, 3, &body), Ok(vec![i32::MAX; 3]));
}

#[test]
fn stored_samples_are_as_they_are() {
    let samples = [i64::from(i32::MIN), -1, 0, 1, i64::from(i32::MAX)];
    let body = verbatim(&samples, 32);
    assert_eq!(mono(BITS_32, 5, &body), Ok(narrow(&samples)));
}

#[test]
fn wasted_bits_are_put_back() {
    let wasted = |zeros| Bits::default().put(0, 1).put(1, 6).put(1, 1).unary(zeros);
    let body = wasted(2).put(-16, 5).put(15, 5);
    assert_eq!(mono(BITS_8, 2, &body), Ok(vec![-128, 120]));
    // One bit is left, and then none.
    let body = wasted(6).put(1, 1).put(0, 1);
    assert_eq!(mono(BITS_8, 2, &body), Ok(vec![-128, 0]));
    for zeros in [7, 8, 100] {
        let body = wasted(zeros).put(0, 16);
        let wrong = Err(ErrorKind::Value("wasted bits"));
        assert_eq!(mono(BITS_8, 2, &body), wrong, "{zeros}");
    }
}

#[test]
fn the_five_fixed_predictors() {
    for (order, factors) in FIXED.into_iter().enumerate() {
        for (bits, depth, limit) in [(BITS_16, 16, 32_767), (BITS_32, 32, 100_000_000)] {
            let samples = noise(40, limit);
            let first = samples[..order].iter().fold(
                subframe(8 + i64::try_from(order).unwrap()),
                |bits, &sample| bits.put(sample, depth),
            );
            let body = first.then(coded(&residual(&samples, factors, 0), depth.min(28)));
            assert_eq!(mono(bits, 40, &body), Ok(narrow(&samples)), "order {order}");
        }
    }
}

/// With every order, and with sums that fit into 32 bits and that do not.
#[test]
fn linear_predictors_of_every_order() {
    for order in 1..=32_usize {
        for (bits, depth, limit, precision, shift) in [
            (BITS_8, 8, 127, 6, 5),
            (BITS_16, 16, 32_767, 15, 15),
            (BITS_32, 32, i64::from(i32::MAX), 15, 15),
        ] {
            let samples = noise(80, limit);
            // Small enough together that the residual has no more bits than a sample.
            let most = (1 << (precision - 1)) / i64::try_from(order).unwrap();
            let factors = noise(order, most.max(1));
            let kind = 31 + i64::try_from(order).unwrap();
            let first = samples[..order]
                .iter()
                .fold(subframe(kind), |bits, &sample| bits.put(sample, depth));
            let start = first
                .put(i64::from(precision) - 1, 4)
                .put(i64::from(shift), 5);
            let start = factors
                .iter()
                .fold(start, |bits, &factor| bits.put(factor, precision));
            let residual = residual(&samples, &factors, shift);
            if residual.iter().any(|value| value.abs() >= 1 << 31) {
                assert_eq!(depth, 32);
                continue;
            }
            let body = start.then(coded(&residual, depth - 4));
            assert_eq!(
                mono(bits, 80, &body),
                Ok(narrow(&samples)),
                "order {order}, {depth} bits"
            );
        }
    }
}

/// The sum is 2^31, one more than fits into 32 bits.
#[test]
fn a_sum_just_too_large_for_32_bits() {
    let low = -32_768;
    let start = (0..4).fold(subframe(35), |bits, _| bits.put(low, 16));
    let start = start.put(14, 4).put(15, 5);
    let start = (0..4).fold(start, |bits, _| bits.put(-16_384, 15));
    let body = start.then(coded(&[-65_536 + 5], 14));
    let samples = mono(BITS_16, 5, &body);
    assert_eq!(samples, Ok(vec![-32_768, -32_768, -32_768, -32_768, 5]));
}

/// The left and right channel stored as each kind of stereo, at the ends of their range.
#[test]
fn two_channels_are_joined() {
    for (bits, depth) in [(BITS_8, 8), (BITS_16, 16), (BITS_32, 32)] {
        let (low, high) = (-(1_i64 << (depth - 1)), (1_i64 << (depth - 1)) - 1);
        let left = [low, high, low, high, -1, 0, 5, -5];
        let right = [low, high, high, low, 0, -1, -8, 8];
        let pairs = || left.iter().zip(&right);
        let side: Vec<_> = pairs().map(|(left, right)| left - right).collect();
        let mid: Vec<_> = pairs().map(|(left, right)| (left + right) >> 1).collect();
        let side = verbatim(&side, depth + 1);
        for (kind, body) in [
            (PLAIN, verbatim(&left, depth).then(verbatim(&right, depth))),
            (LEFT_SIDE, verbatim(&left, depth).then(side.clone())),
            (SIDE_RIGHT, side.clone().then(verbatim(&right, depth))),
            (MID_SIDE, verbatim(&mid, depth).then(side.clone())),
        ] {
            let (header, channels) = decode(&frame(simple(8, kind, bits), &body)).unwrap();
            assert_eq!(header.channels, 2);
            assert_eq!(
                channels,
                [narrow(&left), narrow(&right)],
                "{kind} at {depth} bits"
            );
        }
    }
}

#[test]
fn a_sample_out_of_range_is_an_error() {
    // 100 and then 28 more, which 8 bits can't hold. One less is the most they can.
    let body = |more| subframe(9).put(100, 8).then(coded(&[more], 4));
    assert_eq!(mono(BITS_8, 2, &body(27)), Ok(vec![100, 127]));
    assert_eq!(mono(BITS_8, 2, &body(28)), Err(ErrorKind::Range(0)));
    assert_eq!(mono(BITS_8, 2, &body(-229)), Err(ErrorKind::Range(0)));
    assert_eq!(mono(BITS_8, 2, &body(-228)), Ok(vec![100, -128]));

    // 63 and one more, which the seven bits left can't hold.
    let start = |kind| Bits::default().put(0, 1).put(kind, 6).put(1, 1).unary(0);
    // A linear predictor whose only factor is 1 does the same as the fixed one.
    let linear = start(32).put(63, 7).put(1, 4).put(0, 5).put(1, 2);
    for start in [start(9).put(63, 7), linear] {
        let body = |more| start.clone().then(coded(&[more], 4));
        assert_eq!(mono(BITS_8, 2, &body(-1)), Ok(vec![126, 124]));
        assert_eq!(mono(BITS_8, 2, &body(1)), Err(ErrorKind::Range(0)));
    }

    // Right is in range, but left is 200 more.
    for (bits, depth) in [(BITS_8, 8), (BITS_32, 32)] {
        let most = (1 << (depth - 1)) - 1;
        let body = verbatim(&[0, 200], depth + 1).then(verbatim(&[0, most], depth));
        let error = decode(&frame(simple(2, SIDE_RIGHT, bits), &body)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Range(0), "{depth}");
    }

    // Left is in range, but right is left less -200.
    let body = verbatim(&[0, 100], 8).then(verbatim(&[0, -200], 9));
    let error = decode(&frame(simple(2, LEFT_SIDE, BITS_8), &body)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Range(1));
    let body = verbatim(&[0, i64::from(i32::MAX)], 32).then(verbatim(&[0, -1], 33));
    let error = decode(&frame(simple(2, LEFT_SIDE, BITS_32), &body)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Range(1));

    // The second channel leaves its range before both are joined.
    let second = subframe(9).put(200, 9).then(coded(&[100], 4));
    let body = verbatim(&[0, 0], 8).then(second);
    let error = decode(&frame(simple(2, LEFT_SIDE, BITS_8), &body)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Range(1));
}

/// A residual has to be more than -2^31, and less than 2^31.
#[test]
fn a_residual_of_32_bits_is_the_most() {
    let most = i64::from(i32::MAX);
    let body = |first: i64, value: i64, low| subframe(9).put(first, 32).then(coded(&[value], low));
    for low in [27, 30] {
        let up = mono(BITS_32, 2, &body(-1, most, low));
        assert_eq!(up, Ok(vec![-1, i32::MAX - 1]), "{low}");
        let down = mono(BITS_32, 2, &body(0, -most, low));
        assert_eq!(down, Ok(vec![0, -i32::MAX]), "{low}");
        let wrong = Err(ErrorKind::Value("residual"));
        assert_eq!(mono(BITS_32, 2, &body(0, -most - 1, low)), wrong, "{low}");
        assert_eq!(mono(BITS_32, 2, &body(-1, most + 1, low)), wrong, "{low}");
    }
}

/// A Rice code is read a word at a time. So it is tried across the end of a word, at every place.
#[test]
fn long_rice_codes_are_read() {
    for zeros in 0..200 {
        let values = [zeros, -zeros, 1, zeros / 2, -1];
        let body = subframe(8).then(coded(&values, 0));
        assert_eq!(mono(BITS_16, 5, &body), Ok(narrow(&values)), "{zeros}");
    }
}

#[test]
fn partitions_have_their_own_coding() {
    // Four parts of four samples. The first lacks one that is stored, and the third has no bits.
    let body = subframe(9).put(10, 16).put(0, 2).put(2, 4);
    let body = body.put(1, 4).rice(1, 1).rice(-1, 1).rice(2, 1);
    let body = body
        .put(15, 4)
        .put(6, 5)
        .put(-32, 6)
        .put(31, 6)
        .put(0, 6)
        .put(1, 6);
    let body = body.put(15, 4).put(0, 5);
    let body = body.put(0, 4).rice(0, 0).rice(3, 0).rice(0, 0).rice(-3, 0);
    let samples = [
        10, 11, 10, 12, -20, 11, 11, 12, 12, 12, 12, 12, 12, 15, 15, 12,
    ];
    assert_eq!(mono(BITS_16, 16, &body), Ok(samples.to_vec()));
}

#[test]
fn partitions_that_do_not_divide_the_block_are_refused() {
    let body = |order: i64, partitions: i64| {
        let start = subframe(8 + order).put(0, 16 * u32::try_from(order).unwrap());
        start.put(0, 2).put(partitions, 4).put(0, 64)
    };
    let wrong = Err(ErrorKind::Value("partition order"));
    assert_eq!(mono(BITS_16, 18, &body(0, 2)), wrong);
    // Each part has to be larger than the order.
    assert_eq!(mono(BITS_16, 16, &body(4, 2)), wrong);
    assert_eq!(mono(BITS_16, 4, &body(4, 0)), wrong);
    assert_eq!(mono(BITS_16, 16, &body(0, 15)), wrong);
    // There is not even room for the samples that are stored.
    let error = mono(BITS_16, 3, &body(4, 0));
    assert_eq!(error, Err(ErrorKind::Value("order of the predictor")));
}

#[test]
fn reserved_values_are_refused() {
    let value = |body: Bits| match mono(BITS_16, 16, &body.put(0, 600)) {
        Err(ErrorKind::Value(part)) => part,
        other => panic!("{other:?}"),
    };
    assert_eq!(value(Bits::default().put(1, 1)), "first bit of a subframe");
    for kind in (2..8).chain(13..32) {
        assert_eq!(value(subframe(kind)), "type of a subframe", "{kind}");
    }
    let linear = || subframe(32).put(0, 16);
    assert_eq!(value(linear().put(15, 4)), "precision of the predictor");
    assert_eq!(
        value(linear().put(0, 4).put(-1, 5)),
        "shift of the predictor"
    );
    assert_eq!(value(subframe(8).put(2, 2)), "coding of the residual");
    assert_eq!(value(subframe(8).put(3, 2)), "coding of the residual");

    // Four bits of padding, the last of which is set.
    let padded = |last| subframe(0).put(3, 12).put(last, 4);
    assert_eq!(mono(BITS_12, 16, &padded(0)), Ok(vec![3; 16]));
    let wrong = Err(ErrorKind::Value("padding of the frame"));
    assert_eq!(mono(BITS_12, 16, &padded(1)), wrong);
}

#[test]
fn a_header_with_reserved_values_is_refused() {
    let kind = |bytes: &[u8]| {
        let error = decode(&header(bytes.to_vec())).unwrap_err();
        assert_eq!(error.frame, None);
        error.kind
    };
    assert_eq!(kind(&[0xFF, 0xFA, 0x19, 0x08, 0]), ErrorKind::NoStart);
    assert_eq!(kind(&[0xFE, 0xF8, 0x19, 0x08, 0]), ErrorKind::NoStart);
    assert_eq!(
        kind(&[0xFF, 0xF8, 0x09, 0x08, 0]),
        ErrorKind::Value("block size")
    );
    let size = [0xFF, 0xF8, 0x79, 0x08, 0, 0xFF, 0xFF];
    assert_eq!(kind(&size), ErrorKind::Value("block size"));
    assert_eq!(
        kind(&[0xFF, 0xF8, 0x1F, 0x08, 0]),
        ErrorKind::Value("sample rate")
    );
    for channels in 11..16 {
        let layout = channels << 4 | 8;
        let error = kind(&[0xFF, 0xF8, 0x19, layout, 0]);
        assert_eq!(error, ErrorKind::Value("channels"));
    }
    assert_eq!(
        kind(&[0xFF, 0xF8, 0x19, 0x06, 0]),
        ErrorKind::Value("sample size")
    );
    let reserved = ErrorKind::Value("reserved bit of the frame header");
    assert_eq!(kind(&[0xFF, 0xF8, 0x19, 0x09, 0]), reserved);
    let mut bytes = header(vec![0xFF, 0xF8, 0x19, 0x08, 0]);
    bytes[5] ^= 1;
    assert_eq!(decode(&bytes).unwrap_err().kind, ErrorKind::HeaderSum);
}

/// Matroska files say how long a frame is nowhere else.
#[test]
fn a_header_can_be_read_by_itself() {
    let bytes = header(vec![0xFF, 0xF8, 0x79, 0x18, 0, 3, 231]);
    let (read, size) = FrameHeader::read(&[&bytes[..], &[1, 2, 3]].concat(), None).unwrap();
    assert_eq!((read.samples, read.rate, read.channels), (1000, 44_100, 2));
    assert_eq!(size, bytes.len());
    for len in 0..bytes.len() {
        let error = FrameHeader::read(&bytes[..len], None).unwrap_err();
        assert_eq!(error, ErrorKind::Short, "{len}");
    }
    let mut damaged = bytes;
    damaged[6] ^= 1;
    let error = FrameHeader::read(&damaged, None).unwrap_err();
    assert_eq!(error, ErrorKind::HeaderSum);
}

/// The header of a frame that is a constant for each channel.
fn read(bytes: &[u8]) -> FrameHeader {
    let channels = bytes[3] >> 4;
    let body = (0..=channels).fold(Bits::default(), |bits, _| bits.then(subframe(0).put(0, 16)));
    decode(&frame(header(bytes.to_vec()), &body)).unwrap().0
}

/// Tables 14 and 15.
#[test]
fn the_sizes_and_rates_of_the_tables() {
    let sizes = [
        192, 576, 1152, 2304, 4608, 0, 0, 256, 512, 1024, 2048, 4096, 8192, 16_384, 32_768,
    ];
    for (code, samples) in (1..).zip(sizes).filter(|(_, samples)| *samples > 0) {
        assert_eq!(read(&[0xFF, 0xF8, code << 4 | 9, 8, 0]).samples, samples);
    }
    assert_eq!(read(&[0xFF, 0xF8, 0x69, 8, 0, 0xFF]).samples, 256);
    assert_eq!(read(&[0xFF, 0xF8, 0x79, 8, 0, 0xFF, 0xFE]).samples, 65_535);

    let rates = [
        88_200, 176_400, 192_000, 8000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 96_000,
    ];
    for (code, rate) in (1..).zip(rates) {
        assert_eq!(read(&[0xFF, 0xF8, 0x10 | code, 8, 0]).rate, rate);
    }
    assert_eq!(read(&[0xFF, 0xF8, 0x1C, 8, 0, 255]).rate, 255_000);
    assert_eq!(read(&[0xFF, 0xF8, 0x1D, 8, 0, 0x30, 0x34]).rate, 12_340);
    assert_eq!(read(&[0xFF, 0xF8, 0x1E, 8, 0, 0xFF, 0xFF]).rate, 655_350);
    // The size comes before the rate.
    let both = read(&[0xFF, 0xF8, 0x6C, 8, 0, 9, 7]);
    assert_eq!((both.samples, both.rate), (10, 7000));
}

#[test]
fn numbers_take_one_to_seven_bytes() {
    let number = |second, bytes: &[u8]| {
        let mut start = vec![0xFF, second, 0x19, 8];
        start.extend(bytes);
        read(&start).number
    };
    let frames = |bytes| number(0xF8, bytes);
    assert_eq!(frames(&[0x7F]), Number::Frame(0x7F));
    assert_eq!(frames(&[0xC2, 0x80]), Number::Frame(0x80));
    assert_eq!(frames(&[0xDF, 0xBF]), Number::Frame(0x7FF));
    assert_eq!(frames(&[0xE0, 0xA0, 0x80]), Number::Frame(0x800));
    assert_eq!(frames(&[0xF0, 0x90, 0x80, 0x80]), Number::Frame(0x1_0000));
    assert_eq!(
        frames(&[0xF8, 0x88, 0x80, 0x80, 0x80]),
        Number::Frame(0x20_0000)
    );
    let bytes = [0xFC, 0x84, 0x80, 0x80, 0x80, 0x80];
    assert_eq!(frames(&bytes), Number::Frame(0x400_0000));
    let bytes = [0xFD, 0xBF, 0xBF, 0xBF, 0xBF, 0xBF];
    assert_eq!(frames(&bytes), Number::Frame(0x7FFF_FFFF));

    // The example of section 9.1.5.
    let bytes = [0xFE, 0xAF, 0x9F, 0xB5, 0xA3, 0xB8, 0x80];
    assert_eq!(number(0xF9, &bytes), Number::Sample(51_000_000_000));
    let bytes = [0xFE, 0xBF, 0xBF, 0xBF, 0xBF, 0xBF, 0xBF];
    assert_eq!(number(0xF9, &bytes), Number::Sample(0xF_FFFF_FFFF));
}

#[test]
fn numbers_in_any_other_form_are_refused() {
    for bytes in [
        &[0x80][..],
        &[0xFF],
        &[0xC2, 0x7F],
        &[0xC2, 0xC0],
        // More bytes than it takes.
        &[0xC1, 0xBF],
        &[0xE0, 0x9F, 0xBF],
        &[0xF0, 0x8F, 0xBF, 0xBF],
        &[0xF8, 0x87, 0xBF, 0xBF, 0xBF],
        &[0xFC, 0x83, 0xBF, 0xBF, 0xBF, 0xBF],
        &[0xFE, 0x81, 0xBF, 0xBF, 0xBF, 0xBF, 0xBF],
        // Too large for a count of frames.
        &[0xFE, 0x82, 0x80, 0x80, 0x80, 0x80, 0x80],
    ] {
        let mut start = vec![0xFF, 0xF8, 0x19, 8];
        start.extend(bytes);
        let error = decode(&header(start)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Value("frame number"), "{bytes:X?}");
    }
}

/// The stream info of the clip says that all frames have 576 samples.
#[test]
fn a_position_needs_frames_of_one_size() {
    let clip = include_bytes!("../clips/stereo16.flac");
    let mut info = Setup::read(clip).unwrap().info;
    assert_eq!(Number::Frame(3).position(&info), Some(1728));
    assert_eq!(Number::Sample(1000).position(&info), Some(1000));
    info.max_block += 1;
    assert_eq!(Number::Frame(3).position(&info), None);
    assert_eq!(Number::Frame(0).position(&info), Some(0));
    assert_eq!(Number::Sample(1000).position(&info), Some(1000));
}

#[test]
fn what_a_frame_leaves_out_is_in_the_stream_info() {
    let clip = include_bytes!("../clips/stereo16.flac");
    let mut info = Setup::read(clip).unwrap().info;
    info.rate = 12_345;
    let mut block = Block::new();
    for start in [[0xFF, 0xF8, 0x10, 0x08, 0], [0xFF, 0xF8, 0x19, 0, 0]] {
        let bytes = frame(header(start.to_vec()), &subframe(0).put(7, 16));
        assert_eq!(decode(&bytes).unwrap_err(), Error::from(ErrorKind::NoInfo));
        let mut decoder = Decoder::new(info);
        decoder.decode_packet(&bytes, &mut block).unwrap();
        // The channels are those of the frame all the same.
        assert_eq!(block.channels().len(), 1);
        assert_eq!(block.channel(0)[191], 7);
        let header = block.header().unwrap();
        let rate = if start[2] == 0x10 { 12_345 } else { 44_100 };
        assert_eq!((header.bits, header.rate), (16, rate));

        // It is also found only with the stream info.
        let stream = [&[1, 2, 3], &bytes[..]].concat();
        assert_eq!(decoder.find_frame(&stream), Some(3));
        assert_eq!(Decoder::default().find_frame(&stream), None);
    }
    // One that no setup can have.
    for bits in [0, 3, 33] {
        info.bits = bits;
        let bytes = frame(
            header(vec![0xFF, 0xF8, 0x19, 0, 0]),
            &subframe(0).put(7, 16),
        );
        let error = Decoder::new(info).decode_packet(&bytes, &mut block);
        let wrong = ErrorKind::Value("sample size of the stream");
        assert_eq!(error, Err(Error::from(wrong)), "{bits}");
    }
}

#[test]
fn a_packet_is_one_whole_frame() {
    let body = subframe(0).put(7, 16);
    let mut bytes = frame(simple(16, MONO, BITS_16), &body);
    let size = bytes.len();
    bytes.extend([0; 3]);
    let mut decoder = Decoder::default();
    let mut block = Block::new();
    let error = decoder.decode_packet(&bytes, &mut block).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Extra(3));
    assert_eq!(error.frame.unwrap().samples, 16);
    assert!(block.is_empty());
    assert_eq!(decoder.decode_prefix(&bytes, &mut block), Ok(size));
    for end in 0..size {
        let error = decoder
            .decode_packet(&bytes[..end], &mut block)
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Short);
        assert_eq!(error.frame.is_some(), end >= 8, "{end}");
    }
}

/// Else a reader would ask for more of a damaged stream until it had all of it.
#[test]
fn a_frame_that_does_not_end_is_too_long() {
    let start = simple(16, MONO, BITS_16);
    let mut decoder = Decoder::default();
    let mut block = Block::new();
    let mut last = ErrorKind::Short;
    let mut size = 0;
    while last == ErrorKind::Short {
        size += 1;
        // A Rice code of only zeros.
        let mut bytes = start.clone();
        bytes.extend(subframe(8).put(0, 2).put(0, 4).put(0, 4).bytes());
        bytes.resize(bytes.len() + size, 0);
        last = decoder.decode_prefix(&bytes, &mut block).unwrap_err().kind;
        assert!(size < 1000);
    }
    assert_eq!(last, ErrorKind::TooLong);
}

/// Each sample is a partition of its own, of 5 bits and a code of 23: together twice the 9 bits that a
/// difference takes, and 10 more. With one more bit each, there is no sense in the frame.
#[test]
fn a_frame_can_take_far_more_than_its_samples() {
    let channel = |low: u32| {
        let start = subframe(8).put(1, 2).put(12, 4);
        (0..4096).fold(start, |bits, _| bits.put(i64::from(low), 5).rice(0, low))
    };
    let stereo = |low| {
        let body = channel(low).then(channel(low));
        decode_stream(&frame(simple(4096, LEFT_SIDE, BITS_8), &body))
    };
    assert_eq!(stereo(22), Ok(()));
    assert_eq!(stereo(23), Err(ErrorKind::TooLong));
}

/// Eight channels of 33 samples, 32 of which are only there to predict the last. The factors take more
/// room than all samples.
#[test]
fn a_frame_can_be_mostly_factors() {
    let start = (0..32).fold(subframe(63), |bits, _| bits.put(1, 8));
    let start = start.put(14, 4).put(0, 5);
    let start = (0..32).fold(start, |bits, _| bits.put(0, 15));
    let channel = start.then(coded(&[1], 0));
    let body = (0..8).fold(Bits::default(), |bits, _| bits.then(channel.clone()));
    let bytes = frame(simple(33, 7, BITS_8), &body);
    assert!(bytes.len() > 2 * 8 * 33);
    assert_eq!(decode_stream(&bytes), Ok(()));
}

fn decode_stream(frame: &[u8]) -> Result<(), ErrorKind> {
    match Decoder::default().decode_prefix(frame, &mut Block::new()) {
        Ok(size) => {
            assert_eq!(size, frame.len());
            Ok(())
        }
        Err(error) => Err(error.kind),
    }
}

#[test]
fn a_frame_is_found_among_other_bytes() {
    let body = verbatim(&[1, 2, 3], 16);
    let bytes = frame(simple(3, MONO, BITS_16), &body);
    let decoder = Decoder::default();
    // The first is no header, as its checksum is wrong.
    let mut stream = vec![0xFF, 0xF8, 0x19, 8, 0, 0, 0xFF, 0xFF];
    let at = stream.len();
    stream.extend(&bytes);
    assert_eq!(decoder.find_frame(&stream), Some(at));
    assert_eq!(decoder.find_frame(&stream[..at + 7]), None);
    assert_eq!(decoder.find_frame(&stream[at + 1..]), None);
    assert_eq!(decoder.find_frame(&[]), None);
}

/// Sign extension, and the order of the bytes, as in the two figures of section 8.2.
#[test]
fn samples_go_into_the_checksum_as_whole_bytes() {
    let mut decoder = Decoder::default();
    let mut block = Block::new();
    let mut output = vec![9];
    // 12 bits.
    let body = verbatim(&[-2, 0x123], 12).then(verbatim(&[1, -2048], 12));
    let bytes = frame(simple(2, PLAIN, BITS_12), &body);
    decoder.decode_packet(&bytes, &mut block).unwrap();
    block.put_md5_input(&mut output);
    assert_eq!(output, [9, 0xFE, 0xFF, 1, 0, 0x23, 1, 0, 0xF8]);
    Block::new().put_md5_input(&mut output);
    assert_eq!(output.len(), 9);

    // 20 bits.
    output.clear();
    let bytes = frame(simple(2, MONO, BITS_20), &verbatim(&[-2, 0x7_1234], 20));
    decoder.decode_packet(&bytes, &mut block).unwrap();
    block.put_md5_input(&mut output);
    assert_eq!(output, [0xFE, 0xFF, 0xFF, 0x34, 0x12, 7]);
}
