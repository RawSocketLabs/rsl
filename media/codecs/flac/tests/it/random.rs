//! Frames of every kind, made by an encoder that picks at random what a frame may hold. It was written from the
//! RFC, apart from the decoder.

use std::iter;

use media_flac::{Block, Decoder, ErrorKind, Setup};

use crate::build::{Bits, FIXED, LEFT_SIDE, MID_SIDE, Random, SIDE_RIGHT, frame, header, residual};

/// Samples that differ much or little, or not at all, some of which end in the same number of zeros.
fn sound(random: &mut Random, count: u16, depth: u32) -> Vec<i64> {
    let (low, high) = (-(1_i64 << (depth - 1)), (1_i64 << (depth - 1)) - 1);
    let zeros = if random.chance(50) {
        random.pick(0..=i64::from(depth) - 1)
    } else {
        0
    };
    let kind: u8 = random.pick(0..=3);
    let mut last: i64 = random.pick(low..=high);
    let mut next = || {
        match kind {
            0 => last = random.pick(low..=high),
            1 => last = (last + random.pick::<i64>(-3..=3)).clamp(low, high),
            2 => last = if random.chance(50) { low } else { high },
            _ => {}
        }
        last >> zeros << zeros
    };
    (0..count).map(|_| next()).collect()
}

/// How many bits a number takes with its sign, where 0 takes none.
fn size(value: i64) -> u32 {
    match value {
        0 => 0,
        1.. => 65 - value.leading_zeros(),
        _ => 65 - value.leading_ones(),
    }
}

/// A subframe with these samples.
fn channel(random: &mut Random, samples: &[i64], depth: u32) -> Bits {
    let zeros = samples.iter().map(|sample| sample.trailing_zeros()).min();
    let wasted = if random.chance(50) {
        zeros.unwrap().min(depth - 1)
    } else {
        0
    };
    let depth = depth - wasted;
    let samples: Vec<_> = samples.iter().map(|sample| sample >> wasted).collect();
    let start = |kind: i64, stored: usize| {
        let bits = Bits::default().put(0, 1).put(kind, 6);
        let bits = match wasted {
            0 => bits.put(0, 1),
            _ => bits.put(1, 1).unary(usize::try_from(wasted).unwrap() - 1),
        };
        let stored = samples[..stored].iter();
        stored.fold(bits, |bits, &sample| bits.put(sample, depth))
    };

    let most_order = i64::try_from(samples.len()).unwrap() - 1;
    let is_small = |residual: &[i64]| residual.iter().all(|value| value.abs() < 1 << 31);
    match random.pick(0..=4) {
        0 if samples.iter().all(|sample| *sample == samples[0]) => return start(0, 1),
        1 | 2 => {
            let order: usize = random.pick(0..=most_order.min(4));
            let residual = residual(&samples, FIXED[order], 0);
            if is_small(&residual) {
                let start = start(8 + i64::try_from(order).unwrap(), order);
                return start.then(coded(random, &residual, order));
            }
        }
        3 | 4 if most_order > 0 => {
            let order: usize = random.pick(1..=most_order.min(32));
            let precision: u32 = random.pick(1..=15);
            let shift: u32 = random.pick(0..=15);
            let half = 1 << (precision - 1);
            let is_extreme = random.chance(30);
            let mut factor = || match random.pick(-half..=half - 1) {
                factor if !is_extreme => factor,
                0.. => half - 1,
                _ => -half,
            };
            let factors: Vec<i64> = (0..order).map(|_| factor()).collect();
            let residual = residual(&samples, &factors, shift);
            if is_small(&residual) {
                let start = start(31 + i64::try_from(order).unwrap(), order)
                    .put(i64::from(precision) - 1, 4)
                    .put(i64::from(shift), 5);
                let put = |bits: Bits, &factor: &i64| bits.put(factor, precision);
                return factors
                    .iter()
                    .fold(start, put)
                    .then(coded(random, &residual, order));
            }
        }
        _ => {}
    }
    start(1, samples.len())
}

/// The residual in any number of partitions, each with a coding of its own.
fn coded(random: &mut Random, residual: &[i64], order: usize) -> Bits {
    let widest = |part: &[i64]| part.iter().map(|&value| size(value)).max().unwrap_or(0);
    let is_long = widest(residual) > 31 || random.chance(50);
    let (parameter_bits, escape) = if is_long { (5, 31) } else { (4, 15) };

    let count = residual.len() + order;
    let fits = |log: &i64| count.is_multiple_of(1 << log) && count >> log > order;
    let logs: Vec<i64> = (0..=15).filter(fits).collect();
    let log = logs[random.pick::<usize>(0..=i64::try_from(logs.len()).unwrap() - 1)];
    let mut bits = Bits::default().put(i64::from(is_long), 2).put(log, 4);

    let each = count >> log;
    let (first, others) = residual.split_at(each - order);
    for part in iter::once(first).chain(others.chunks(each)) {
        let width = widest(part);
        // With fewer low bits, a code could take more than 255 zeros.
        let least = i64::from(width.saturating_sub(8));
        if width <= 31 && (least >= escape || random.chance(30)) {
            let width = if random.chance(50) {
                width
            } else {
                random.pick(i64::from(width)..=31)
            };
            bits = bits.put(escape, parameter_bits).put(i64::from(width), 5);
            bits = part
                .iter()
                .fold(bits, |bits, &value| bits.put(value, width));
        } else {
            let low: u32 = random.pick(least..=escape - 1);
            bits = bits.put(i64::from(low), parameter_bits);
            bits = part.iter().fold(bits, |bits, &value| bits.rice(value, low));
        }
    }
    bits
}

/// How a frame gives this size of its samples, as in table 17.
fn size_code(random: &mut Random, depth: u32) -> u8 {
    let code = match depth {
        8 => 1,
        12 => 2,
        16 => 4,
        20 => 5,
        24 => 6,
        32 => 7,
        _ => 0,
    };
    if random.chance(25) { 0 } else { code }
}

/// One channel or more, and a frame that has them in it.
fn any_frame(random: &mut Random, depth: u32) -> (Vec<Vec<i64>>, Vec<u8>) {
    let count: u16 = match random.pick(0..=4) {
        0 => random.pick(1..=16),
        1 => 576,
        2 => 16 << random.pick::<u16>(0..=5),
        _ => random.pick(1..=700),
    };
    let layout: u8 = random.pick(0..=13);
    // Stereo half of the time.
    let layout = if layout > 10 { layout - 3 } else { layout };
    let channels = if layout < 8 { layout + 1 } else { 2 };
    let samples: Vec<_> = (0..channels).map(|_| sound(random, count, depth)).collect();

    let pairs = || samples[0].iter().zip(&samples[1]);
    let side = || {
        pairs()
            .map(|(left, right)| left - right)
            .collect::<Vec<_>>()
    };
    let mid = || {
        pairs()
            .map(|(left, right)| (left + right) >> 1)
            .collect::<Vec<_>>()
    };
    let stored = match layout {
        LEFT_SIDE => vec![(samples[0].clone(), depth), (side(), depth + 1)],
        SIDE_RIGHT => vec![(side(), depth + 1), (samples[1].clone(), depth)],
        MID_SIDE => vec![(mid(), depth), (side(), depth + 1)],
        _ => samples
            .iter()
            .map(|samples| (samples.clone(), depth))
            .collect(),
    };
    let body = stored
        .iter()
        .fold(Bits::default(), |bits, (samples, depth)| {
            bits.then(channel(random, samples, *depth))
        });
    let [high, low] = (count - 1).to_be_bytes();
    let layout = layout << 4 | size_code(random, depth) << 1;
    let start = header(vec![0xFF, 0xF9, 0x70, layout, 5, high, low]);
    (samples, frame(start, &body))
}

#[test]
fn any_frame_decodes_to_what_was_put_in() {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut info = Setup::read(include_bytes!("../clips/stereo16.flac"))
        .unwrap()
        .info;
    let mut block = Block::new();
    for number in 0..2000 {
        let depth: u32 = random.pick(4..=32);
        let (samples, frame) = any_frame(&mut random, depth);
        info.bits = u8::try_from(depth).unwrap();
        let mut decoder = Decoder::new(info);
        let what = format!("frame {number}, {depth} bits");
        let result = decoder.decode_packet(&frame, &mut block);
        assert_eq!(result, Ok(()), "{what}");
        assert_eq!(block.channels().len(), samples.len(), "{what}");
        for (channel, samples) in block.channels().zip(&samples) {
            let channel = channel.iter().map(|&sample| i64::from(sample));
            assert!(channel.eq(samples.iter().copied()), "{what}");
        }

        // As part of a stream, unless it takes far more than it would need.
        let stored = samples.len() * samples[0].len() * usize::try_from(depth + 1).unwrap() / 8;
        let is_long = frame.len() > 2 * stored;
        let is_too_long = |kind| is_long && kind == ErrorKind::TooLong;
        let stream = [&frame[..], &[0xFF; 40]].concat();
        match decoder.decode_prefix(&stream, &mut block) {
            Ok(size) => assert_eq!(size, frame.len(), "{what}"),
            Err(error) => assert!(is_too_long(error.kind), "{what}: {error}"),
        }
        let end: usize = random.pick(0..=i64::try_from(frame.len()).unwrap() - 1);
        let error = decoder
            .decode_prefix(&stream[..end], &mut block)
            .unwrap_err();
        let is_short = error.kind == ErrorKind::Short;
        assert!(
            is_short || is_too_long(error.kind),
            "{what} up to {end}: {error}"
        );
    }
}
