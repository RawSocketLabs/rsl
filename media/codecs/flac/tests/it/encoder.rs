//! What the encoder makes, decoded again.

use md5::{Digest, Md5};
use media_flac::{
    Block, BlockKind, ChannelMask, Decoder, EncodeError, Encoder, Format, Number, Setup, StreamInfo,
};

use crate::build::Random;

/// Samples of all channels, each of them by itself.
type Channels = Vec<Vec<i32>>;

fn slices(channels: &Channels) -> impl Iterator<Item = &[i32]> {
    channels.iter().map(Vec::as_slice)
}

/// Makes a whole file as the documentation says.
fn encode(format: Format, channels: &Channels) -> Vec<u8> {
    let mut encoder = Encoder::new(format).unwrap();
    let mut file = encoder.start();
    let size = encoder.block_size();
    let whole = channels[0].len() / size;
    for index in 0..whole {
        let block = channels.iter().map(|all| &all[index * size..][..size]);
        encoder.encode(block, &mut file).unwrap();
    }
    let rest = channels.iter().map(|all| &all[whole * size..]);
    let mut input = Vec::new();
    format.put_md5_input(slices(channels), &mut input).unwrap();
    let md5 = Md5::digest(&input).into();
    let info = encoder.finish(rest, Some(md5), &mut file).unwrap();
    file[StreamInfo::AT..][..34].copy_from_slice(&info.write().unwrap());
    file
}

/// Decodes a file, and checks that what it says about itself is so.
fn decode(file: &[u8]) -> (StreamInfo, Channels) {
    let setup = Setup::read(file).unwrap();
    let info = setup.info;
    let mut decoder = Decoder::new(info);
    let mut block = Block::new();
    let mut channels = vec![Vec::new(); info.channels.into()];
    let mut input = Vec::new();
    let mut sizes = Vec::new();
    let mut at = setup.size;
    while at < file.len() {
        let size = decoder.decode_prefix(&file[at..], &mut block).unwrap();
        let header = block.header().unwrap();
        assert_eq!(
            header.number,
            Number::Frame(sizes.len().try_into().unwrap())
        );
        assert_eq!(
            (header.rate, header.bits, header.channels),
            (info.rate, info.bits, info.channels)
        );
        for (all, new) in channels.iter_mut().zip(block.channels()) {
            all.extend(new);
        }
        block.put_md5_input(&mut input);
        sizes.push(u32::try_from(size).unwrap());
        at += size;
    }
    let count = channels[0].len() as u64;
    assert_eq!(info.samples, (count > 0).then_some(count));
    assert_eq!(info.min_frame, sizes.iter().copied().min());
    assert_eq!(info.max_frame, sizes.iter().copied().max());
    assert_eq!(info.md5, Some(Md5::digest(&input).into()));
    (info, channels)
}

/// The least and the most that a sample of this many bits can be.
fn limits(bits: u8) -> (i64, i64) {
    let half = 1_i64 << (bits - 1);
    (-half, half - 1)
}

/// Sound of a kind that is picked at random: noise, a line that wanders, a tone, only the least and the most, silence
/// with one click, or always the same. Some of it ends in zeros.
fn sound(random: &mut Random, count: usize, bits: u8) -> Vec<i32> {
    let (low, high) = limits(bits);
    let zeros: u32 = if random.chance(25) {
        random.pick(0..=i64::from(bits) - 1)
    } else {
        0
    };
    let kind: u8 = random.pick(0..=6);
    let step = 1 + (high >> random.pick::<u32>(2..=12));
    let turn = random.pick::<i32>(1..=3000);
    let click = random.pick(0..=i64::try_from(count).unwrap());
    let mut last: i64 = random.pick(low..=high);
    let mut next = |at: usize| {
        match kind {
            0 => last = random.pick(low..=high),
            1 => last = (last + random.pick::<i64>(-step..=step)).clamp(low, high),
            2 => last = tone(at, turn, high) + random.pick::<i64>(-1..=0),
            3 => last = if at.is_multiple_of(2) { low } else { high },
            4 => last = if random.chance(50) { low } else { high },
            5 => last = if at == click { low } else { 0 },
            _ => {}
        }
        i32::try_from(last >> zeros << zeros).unwrap()
    };
    (0..count).map(&mut next).collect()
}

/// A sine wave of nearly full size.
fn tone(at: usize, turn: i32, high: i64) -> i64 {
    let angle = f64::from(turn) / 1000.0 * f64::from(u32::try_from(at).unwrap());
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "it is below 2^31"
    )]
    let sample = (angle.sin() * (high - 1) as f64) as i64;
    sample
}

/// All sample sizes and numbers of channels, with blocks of every length at the end.
#[test]
fn any_sound_comes_back_as_it_was() {
    let mut random = Random(0x2545_F491_4F6C_DD1D);
    for bits in 4..=32 {
        for round in 0..24 {
            let count = 1 + round % 8;
            let len: usize = match random.pick(0..=3) {
                0 => random.pick(0..=40),
                1 => 4096 * random.pick::<usize>(1..=2),
                _ => random.pick(1..=6000),
            };
            let mut channels: Channels =
                (0..count).map(|_| sound(&mut random, len, bits)).collect();
            // Two that are alike, or opposite, or both extreme.
            if count == 2 && random.chance(60) {
                let is_opposite = random.chance(50);
                let (_, high) = limits(bits);
                let high = i32::try_from(high).unwrap();
                channels[1] = channels[0]
                    .iter()
                    .map(|&left| {
                        if is_opposite {
                            !left
                        } else {
                            left.max(1 - high) - 1
                        }
                    })
                    .collect();
            }
            let format = Format::new(44_100, u8::try_from(count).unwrap(), bits);
            let file = encode(format, &channels);
            let (info, decoded) = decode(&file);
            assert_eq!((info.min_block, info.max_block), (4096, 4096));
            assert!(decoded == channels, "{bits} bits, round {round}");

            // It never takes more than the samples as they are. A frame has 12 bytes at most apart from its channels,
            // and each of those one, and up to 7 bits to fill the last byte.
            let frames = len.div_ceil(4096);
            let stored = (len * count * usize::from(bits)).div_ceil(8);
            let most = 42 + stored + frames * (13 + count);
            assert!(file.len() <= most, "{} > {most}, {bits} bits", file.len());
        }
    }
}

/// The difference of two channels with 32 bits takes 33.
#[test]
fn the_most_extreme_samples_come_back() {
    let (low, high) = (i32::MIN, i32::MAX);
    let pattern = |of: fn(usize) -> bool| -> Vec<i32> {
        (0..5000)
            .map(|at| if of(at) { low } else { high })
            .collect()
    };
    let every_second = pattern(|at| at % 2 == 0);
    let every_other = pattern(|at| at % 2 == 1);
    let pairs = pattern(|at| at % 4 < 2);
    for channels in [
        vec![every_second.clone(), every_other.clone()],
        vec![every_second.clone(), every_second.clone()],
        vec![every_second.clone(), pairs.clone()],
        vec![vec![low; 5000], vec![high; 5000]],
        vec![vec![high; 5000], every_other],
        vec![every_second],
        vec![pairs],
    ] {
        let count = u8::try_from(channels.len()).unwrap();
        let file = encode(Format::new(48_000, count, 32), &channels);
        assert_eq!(decode(&file).1, channels);
    }
}

/// How far a sample is from what is predicted can take more than 32 bits, or be the one number of 32 bits that is not
/// allowed.
#[test]
fn a_jump_from_quiet_to_the_most_extreme_comes_back() {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut click: Vec<i32> = (0..4096).map(|at| at % 2).collect();
    click[1000] = i32::MIN;
    let quiet = (0..2048).map(|_| random.pick(0..=1));
    let mut mixed: Vec<i32> = quiet.collect();
    let loud = (0..2048).map(|_| {
        if random.chance(50) {
            i32::MIN + 1
        } else {
            i32::MAX
        }
    });
    mixed.extend(loud);
    for samples in [click, mixed] {
        let channels = vec![samples];
        let (_, decoded) = decode(&encode(Format::new(48_000, 1, 32), &channels));
        assert_eq!(decoded, channels);
    }
}

/// The ways to store two channels are 1, 8, 9 and 10 in the header of a frame (table 16).
#[test]
fn stereo_is_stored_in_the_best_of_four_ways() {
    let mut random = Random(0x2545_F491_4F6C_DD1D);
    let line: Vec<i32> = (0..4096).map(|at| at * 3 - 5000).collect();
    let mut noise = || -> Vec<i32> { (0..4096).map(|_| random.pick(-50..=50)).collect() };
    let (one, other) = (noise(), noise());
    let add = |factor: i32| -> Vec<i32> {
        let pairs = line.iter().zip(&one);
        pairs.map(|(line, noise)| line + factor * noise).collect()
    };
    for (left, right, way) in [
        (&one, &other, 1),
        (&line, &add(1), 8),
        (&add(1), &line, 9),
        (&add(1), &add(-1), 10),
    ] {
        let mut frame = Vec::new();
        let mut encoder = Encoder::new(Format::new(48_000, 2, 16)).unwrap();
        encoder.encode([&left[..], &right[..]], &mut frame).unwrap();
        assert_eq!(frame[3] >> 4, way);
    }
}

/// The low bits of these are such that codes take more than what they add up to suggests.
#[test]
fn samples_are_stored_as_they_are_if_codes_take_more() {
    let mut random = Random(0x2545_F491_4F6C_DD1D);
    let samples: Vec<i32> = (0..4096)
        .map(|_| match (random.chance(70), random.chance(50)) {
            (true, true) => 32,
            (true, false) => -33,
            (false, true) => 64,
            (false, false) => -65,
        })
        .collect();
    let mut frame = Vec::new();
    let mut encoder = Encoder::new(Format::new(48_000, 1, 8)).unwrap();
    encoder.encode([&samples[..]], &mut frame).unwrap();
    // The header has six bytes, that of the channel one, and the checksum two.
    assert_eq!(frame.len(), 6 + 1 + 4096 + 2);
}

/// The streamable subset has no predictors of an order above 12 up to 48 kHz (section 7).
#[test]
fn predictors_are_short() {
    let mut random = Random(0x2545_F491_4F6C_DD1D);
    let mut orders = Vec::new();
    for _ in 0..200 {
        // A repeated noise is best predicted from as far before as it is long.
        let period = random.pick::<usize>(2..=30);
        let part: Vec<i32> = (0..period).map(|_| random.pick(-20_000..=20_000)).collect();
        let samples = part.iter().cycle().take(4096);
        let samples: Vec<i32> = samples
            .map(|sample| sample + random.pick::<i32>(-20..=20))
            .collect();
        let mut frame = Vec::new();
        let mut encoder = Encoder::new(Format::new(48_000, 1, 16)).unwrap();
        encoder.encode([&samples[..]], &mut frame).unwrap();
        // The header has six bytes, and then comes the kind of the channel. From 32 on it is an order less one.
        orders.extend((frame[6] >> 1).checked_sub(31));
    }
    assert_eq!(orders.iter().max(), Some(&12));
}

/// The frames that ffmpeg made of the same samples, at its usual level, are not smaller.
#[test]
fn files_are_as_small_as_those_of_others() {
    for file in [
        &include_bytes!("../clips/stereo16.flac")[..],
        include_bytes!("../clips/stereo24.flac"),
        include_bytes!("../clips/stereo32.flac"),
        include_bytes!("../clips/surround.flac"),
    ] {
        let (info, channels) = decode(file);
        let format = Format::new(info.rate, info.channels, info.bits);
        let new = encode(format, &channels);
        assert_eq!(decode(&new).1, channels);
        let size = |file: &[u8]| file.len() - Setup::read(file).unwrap().size;
        assert!(size(&new) <= size(file), "{} bits", info.bits);
    }
}

/// What can be predicted takes next to nothing.
#[test]
fn simple_sound_becomes_small() {
    let line: Vec<i32> = (0..4096).map(|at| at * 7 - 9000).collect();
    let tone: Vec<i32> = (0..4096)
        .map(|at| i32::try_from(tone(at, 130, 32_000)).unwrap())
        .collect();
    let steps: Vec<i32> = tone.iter().map(|sample| sample << 8).collect();
    let silence = vec![0; 4096];
    let frame = |channels: &[&[i32]], bits| {
        let count = u8::try_from(channels.len()).unwrap();
        let mut encoder = Encoder::new(Format::new(48_000, count, bits)).unwrap();
        let mut frame = Vec::new();
        encoder
            .encode(channels.iter().copied(), &mut frame)
            .unwrap();
        frame.len()
    };
    // Eight bytes of header and checksums, one for the kind of the channel, and the sample.
    assert_eq!(frame(&[&silence], 16), 8 + 1 + 2);
    // One bit for each sample at least.
    assert!(frame(&[&line], 16) < 512 + 64);
    // A tone takes less than a third of what its samples do.
    let one = frame(&[&tone], 16);
    assert!(one < 8192 / 3, "{one}");
    // The bits that are zero in all samples cost nothing.
    assert!(frame(&[&steps], 24) < one + 64);
    // Nor does a second channel that is the same, or nearly.
    assert_eq!(frame(&[&tone, &tone], 16), one + 1 + 3);
    let louder: Vec<i32> = tone.iter().map(|sample| sample + 5).collect();
    assert!(frame(&[&tone, &louder], 16) < one + 8);
}

/// The same bytes come out everywhere, so a file can be made again. A change of this sum is no mistake as long as it
/// is meant: it says what the encoder made on 2026-12-28.
#[test]
fn files_are_the_same_on_every_machine() {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut sum = Md5::new();
    for bits in [8, 16, 24, 32] {
        for _ in 0..8 {
            let channels = vec![
                wander(&mut random, 9000, bits),
                wander(&mut random, 9000, bits),
            ];
            sum.update(encode(Format::new(48_000, 2, bits), &channels));
        }
    }
    let sum: [u8; 16] = sum.finalize().into();
    let sum = u128::from_be_bytes(sum);
    assert_eq!(
        sum, 0xb6ee_0a98_6ce6_4c51_c8e3_1304_ad5a_728f,
        "{sum:#034x}"
    );
}

/// Sound made with whole numbers only.
fn wander(random: &mut Random, count: usize, bits: u8) -> Vec<i32> {
    let (low, high) = limits(bits);
    let step = 1 + (high >> 6);
    let (mut speed, mut last) = (0, 0);
    let next = || {
        speed = (speed + random.pick::<i64>(-step..=step)).clamp(-step * 4, step * 4);
        last = (last + speed).clamp(low, high);
        i32::try_from(last).unwrap()
    };
    std::iter::repeat_with(next).take(count).collect()
}

#[test]
fn every_rate_and_size_is_stated() {
    for rate in [
        0, 1, 999, 8_000, 11_025, 12_000, 12_340, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000,
        65_535, 65_536, 88_200, 96_000, 176_400, 192_000, 255_000, 256_000, 352_800, 384_000,
        655_350, 655_360, 1_048_575,
    ] {
        for len in [
            1, 2, 15, 16, 192, 255, 256, 257, 512, 576, 1152, 2048, 2304, 4095,
        ] {
            let channels = vec![(0..len).map(|at| at % 7).collect()];
            let (info, decoded) = decode(&encode(Format::new(rate, 1, 12), &channels));
            assert_eq!((info.rate, info.bits), (rate, 12));
            assert!(decoded == channels, "{len} samples at {rate}");
        }
    }
}

/// From table 14 to 17 of the RFC, by hand.
#[test]
fn the_header_of_a_frame() {
    let frame = |rate, bits, len| {
        let mut encoder = Encoder::new(Format::new(rate, 1, bits)).unwrap();
        let mut frame = Vec::new();
        let channel = vec![0; len];
        if len == encoder.block_size() {
            encoder.encode([&channel[..]], &mut frame).unwrap();
        } else {
            encoder.finish([&channel[..]], None, &mut frame).unwrap();
        }
        frame
    };
    assert_eq!(frame(48_000, 16, 4096)[..5], [0xFF, 0xF8, 0xCA, 0x08, 0]);
    assert_eq!(frame(44_100, 24, 100)[..6], [0xFF, 0xF8, 0x69, 0x0C, 0, 99]);
    assert_eq!(
        frame(96_000, 8, 1000)[..7],
        [0xFF, 0xF8, 0x7B, 0x02, 0, 3, 231]
    );
    assert_eq!(frame(12_000, 20, 576)[..6], [0xFF, 0xF8, 0x2C, 0x0A, 0, 12]);
    assert_eq!(
        frame(11_025, 32, 192)[..7],
        [0xFF, 0xF8, 0x1D, 0x0E, 0, 43, 17]
    );
    assert_eq!(
        frame(384_000, 13, 4096)[..7],
        [0xFF, 0xF8, 0xCE, 0, 0, 150, 0]
    );
    assert_eq!(frame(655_360, 16, 4096)[..5], [0xFF, 0xF8, 0xC0, 0x08, 0]);
}

/// The first example of the RFC (appendix D.1).
#[test]
fn the_stream_info_is_written_as_it_was_read() {
    let content = [
        0x10, 0, 0x10, 0, 0, 0, 0x0F, 0, 0, 0x0F, 0x0A, 0xC4, 0x42, 0xF0, 0, 0, 0, 0x01, 0x3E,
        0x84, 0xB4, 0x18, 0x07, 0xDC, 0x69, 0x03, 0x07, 0x58, 0x6A, 0x3D, 0xAD, 0x1A, 0x2E, 0x0F,
    ];
    let info = StreamInfo::read(&content).unwrap();
    assert_eq!(info.write(), Ok(content));

    let mut unknown = info;
    (unknown.min_frame, unknown.samples, unknown.md5) = (None, None, None);
    assert_eq!(StreamInfo::read(&unknown.write().unwrap()), Ok(unknown));
    let mut large = unknown;
    (large.min_frame, large.samples) = (Some(1 << 24), Some(1 << 36));
    assert_eq!(large.write(), unknown.write());
    let mut most = info;
    (most.rate, most.channels, most.bits) = ((1 << 20) - 1, 8, 32);
    (most.max_frame, most.samples) = (Some((1 << 24) - 1), Some((1 << 36) - 1));
    assert_eq!(StreamInfo::read(&most.write().unwrap()), Ok(most));

    let wrong: [fn(&mut StreamInfo); 8] = [
        |info| info.rate = 1 << 20,
        |info| info.channels = 0,
        |info| info.channels = 9,
        |info| info.bits = 3,
        |info| info.bits = 33,
        |info| info.min_block = 15,
        |info| info.max_block = 4095,
        |info| info.bits = 0,
    ];
    for (index, change) in wrong.iter().enumerate() {
        let mut info = info;
        change(&mut info);
        assert!(info.write().is_err(), "{index}");
    }
}

#[test]
fn speakers_get_a_tag_if_they_are_not_the_usual_ones() {
    let start = |channels, speakers: Option<u32>| {
        let mut format = Format::new(48_000, channels, 16);
        format.speakers = speakers.map(ChannelMask);
        let encoder = Encoder::new(format).unwrap();
        let start = encoder.start();
        let setup = Setup::read(&start).unwrap();
        assert_eq!(setup.size, start.len());
        assert_eq!(setup.info, encoder.info());
        (start, setup.blocks)
    };
    for usual in [None, Some(0x3)] {
        let (start, blocks) = start(2, usual);
        assert_eq!((start.len(), blocks.len()), (42, 0));
    }
    // No speaker for any channel is something else than none given.
    let (none, blocks) = start(2, Some(0));
    let content = &none[blocks[0].at..];
    assert_eq!(ChannelMask::read(content), Ok(Some(ChannelMask(0))));
    let (start, blocks) = start(6, Some(0x3F));
    let [block] = blocks[..] else {
        panic!("{blocks:?}")
    };
    assert_eq!(block.kind, BlockKind::Comment);
    let content = &start[block.at..];
    assert_eq!(content.len(), block.size);
    assert_eq!(
        content,
        b"\x0a\0\0\0media-flac\x01\0\0\0\x26\0\0\0WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x3f"
    );
    assert_eq!(ChannelMask::read(content), Ok(Some(ChannelMask(0x3F))));
}

#[test]
fn formats_that_flac_can_not_have_are_refused() {
    let refused = |format| Encoder::new(format).err();
    for (rate, channels, bits, part) in [
        (1 << 20, 2, 16, "rate"),
        (48_000, 0, 16, "number of channels"),
        (48_000, 9, 16, "number of channels"),
        (48_000, 2, 3, "sample size"),
        (48_000, 2, 33, "sample size"),
    ] {
        let format = Format::new(rate, channels, bits);
        assert_eq!(refused(format), Some(EncodeError::Format(part)));
        let error = format.put_md5_input([], &mut Vec::new());
        assert_eq!(error, Err(EncodeError::Format(part)));
    }
    let mut format = Format::new(48_000, 2, 16);
    format.speakers = Some(ChannelMask(0x7));
    assert_eq!(
        refused(format),
        Some(EncodeError::Format("set of speakers"))
    );
}

/// After an error the encoder goes on as if nothing had been.
#[test]
fn wrong_samples_change_nothing() {
    let format = Format::new(48_000, 2, 16);
    let good: Vec<i32> = (0..4096).map(|at| at % 100 * 300).collect();
    let mut loud = good.clone();
    loud[4095] = 32_768;
    let mut quiet = good.clone();
    quiet[0] = -32_769;
    let long = [&good[..], &[0]].concat();
    let wrong: [(&[&[i32]], EncodeError); 9] = [
        (&[], EncodeError::Channels),
        (&[&good], EncodeError::Channels),
        (&[&good, &good, &good], EncodeError::Channels),
        (&[&good, &good[1..]], EncodeError::Uneven(1)),
        (&[&good[1..], &good[1..]], EncodeError::Length),
        (&[&long, &long], EncodeError::Length),
        (&[&good, &loud], EncodeError::Range(1)),
        (&[&quiet, &good], EncodeError::Range(0)),
        (&[], EncodeError::Channels),
    ];
    let mut one = Encoder::new(format).unwrap();
    let mut other = one.clone();
    let (mut file, mut expected) = (vec![1, 2, 3], vec![1, 2, 3]);
    for (channels, error) in wrong {
        let before = (file.clone(), one.info());
        assert_eq!(one.encode(channels.iter().copied(), &mut file), Err(error));
        assert_eq!((file.clone(), one.info()), before);
        one.encode([&good[..], &good], &mut file).unwrap();
        other.encode([&good[..], &good], &mut expected).unwrap();
        assert!(file == expected);
    }
    // What is left has to be less than a block.
    let error = one.clone().finish([&good[..], &good], None, &mut file);
    assert_eq!(error, Err(EncodeError::Length));
    assert!(file == expected);
    let info = one.finish([&[][..], &[]], None, &mut file).unwrap();
    assert!(file == expected);
    assert_eq!(info.samples, Some(9 * 4096));

    let mut input = vec![9];
    let error = format.put_md5_input([&good[..], &loud], &mut input);
    assert_eq!((error, input), (Err(EncodeError::Range(1)), vec![9]));
}

#[test]
fn the_input_of_the_checksum() {
    let input = |bits, channels: &[&[i32]]| {
        let count = u8::try_from(channels.len()).unwrap();
        let mut input = Vec::new();
        Format::new(48_000, count, bits)
            .put_md5_input(channels.iter().copied(), &mut input)
            .unwrap();
        input
    };
    assert_eq!(input(8, &[&[1, -1]]), [1, 0xFF]);
    assert_eq!(
        input(12, &[&[1, -2], &[0x7FF, 3]]),
        [1, 0, 0xFF, 7, 0xFE, 0xFF, 3, 0]
    );
    assert_eq!(input(20, &[&[-0x1_2345]]), [0xBB, 0xDC, 0xFE]);
    assert_eq!(input(32, &[&[i32::MIN]]), [0, 0, 0, 0x80]);
    assert_eq!(input(16, &[&[], &[]]), [0; 0]);
}
