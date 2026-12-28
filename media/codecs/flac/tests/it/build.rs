//! Writes frames bit by bit, with checksums of its own.

use std::ops::RangeInclusive;

use media_flac::{Block, Decoder, Error, FrameHeader};

/// Bits, the highest of each number first.
#[derive(Clone, Debug, Default)]
pub(crate) struct Bits(pub(crate) Vec<bool>);

impl Bits {
    /// The lowest `count` bits of a number, which may be negative.
    pub(crate) fn put(mut self, value: i64, count: u32) -> Self {
        for bit in (0..count).rev() {
            self.0.push(value >> bit.min(63) & 1 == 1);
        }
        self
    }

    /// This many zeros and a one.
    pub(crate) fn unary(mut self, zeros: usize) -> Self {
        self.0.extend(vec![false; zeros]);
        self.0.push(true);
        self
    }

    /// A number in a Rice code with `low` bits after the one.
    pub(crate) fn rice(self, value: i64, low: u32) -> Self {
        let folded = if value < 0 { -2 * value - 1 } else { 2 * value };
        let zeros = usize::try_from(folded >> low).unwrap();
        self.unary(zeros).put(folded, low)
    }

    pub(crate) fn then(mut self, other: Self) -> Self {
        self.0.extend(other.0);
        self
    }

    /// Whole bytes, with zeros at the end.
    pub(crate) fn bytes(&self) -> Vec<u8> {
        let byte = |bits: &[bool]| {
            (0..8).fold(0, |byte, at| {
                byte << 1 | u8::from(bits.get(at) == Some(&true))
            })
        };
        self.0.chunks(8).map(byte).collect()
    }
}

/// How far each sample is from what the factors predict, the first of which is for the sample just
/// before.
pub(crate) fn residual(samples: &[i64], factors: &[i64], shift: u32) -> Vec<i64> {
    (factors.len()..samples.len())
        .map(|at| {
            let before = samples[..at].iter().rev();
            let sum: i64 = before
                .zip(factors)
                .map(|(sample, factor)| sample * factor)
                .sum();
            samples[at] - (sum >> shift)
        })
        .collect()
}

/// The factors of the five fixed predictors, as in table 20.
pub(crate) const FIXED: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];

/// Numbers without a pattern, but the same ones every time.
pub(crate) struct Random(pub(crate) u64);

impl Random {
    pub(crate) fn pick<T: TryFrom<i64>>(&mut self, range: RangeInclusive<i64>) -> T {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        let values = range.end() - range.start() + 1;
        let picked = range.start() + i64::try_from(self.0 >> 1).unwrap() % values;
        T::try_from(picked).unwrap_or_else(|_| panic!("{picked} is too large"))
    }

    /// True this many times out of a hundred.
    pub(crate) fn chance(&mut self, percent: i64) -> bool {
        self.pick::<i64>(1..=100) <= percent
    }
}

/// The remainder of the bytes divided by a polynomial of `width` bits.
fn remainder(bytes: &[u8], polynomial: u32, width: u32) -> u32 {
    let mut sum = 0;
    for byte in bytes {
        for bit in (0..8).rev() {
            let top = sum >> (width - 1) & 1;
            sum = sum << 1 & ((1 << width) - 1);
            if top != u32::from(byte >> bit & 1) {
                sum ^= polynomial;
            }
        }
    }
    sum
}

/// The bytes and their checksum as the header of a frame.
pub(crate) fn header(mut bytes: Vec<u8>) -> Vec<u8> {
    bytes.push(u8::try_from(remainder(&bytes, 0x07, 8)).unwrap());
    bytes
}

/// The header and what follows it, with the checksum of both.
pub(crate) fn frame(mut header: Vec<u8>, body: &Bits) -> Vec<u8> {
    header.extend(body.bytes());
    summed(header)
}

/// The bytes and their checksum as a frame.
pub(crate) fn summed(mut bytes: Vec<u8>) -> Vec<u8> {
    let sum = u16::try_from(remainder(&bytes, 0x8005, 16)).unwrap();
    bytes.extend(sum.to_be_bytes());
    bytes
}

/// How a frame lays out its channels, as in table 16.
pub(crate) const MONO: u8 = 0;
pub(crate) const PLAIN: u8 = 1;
pub(crate) const LEFT_SIDE: u8 = 8;
pub(crate) const SIDE_RIGHT: u8 = 9;
pub(crate) const MID_SIDE: u8 = 10;

/// How a frame gives the sizes of its samples, as in table 17.
pub(crate) const BITS_8: u8 = 1;
pub(crate) const BITS_12: u8 = 2;
pub(crate) const BITS_16: u8 = 4;
pub(crate) const BITS_20: u8 = 5;
pub(crate) const BITS_32: u8 = 7;

/// The header of the first frame of a stream, at 48 kHz.
pub(crate) fn simple(samples: u16, channels: u8, bits: u8) -> Vec<u8> {
    let [high, low] = (samples - 1).to_be_bytes();
    header(vec![
        0xFF,
        0xF8,
        0x7A,
        channels << 4 | bits << 1,
        0,
        high,
        low,
    ])
}

/// The start of a subframe that wastes no bits.
pub(crate) fn subframe(kind: i64) -> Bits {
    Bits::default().put(0, 1).put(kind, 6).put(0, 1)
}

/// A subframe that stores these samples as they are.
pub(crate) fn verbatim(samples: &[i64], depth: u32) -> Bits {
    samples
        .iter()
        .fold(subframe(1), |bits, &sample| bits.put(sample, depth))
}

/// Decodes a frame in both ways, which have to agree, and gives each channel.
pub(crate) fn decode(frame: &[u8]) -> Result<(FrameHeader, Vec<Vec<i32>>), Error> {
    let mut decoder = Decoder::default();
    let mut block = Block::new();
    let as_packet = decoder.decode_packet(frame, &mut block);
    let packet = block.clone();
    let as_prefix = decoder.decode_prefix(frame, &mut block);
    assert_eq!(packet, block);
    assert_eq!(
        as_packet,
        as_prefix.map(|size| assert_eq!(size, frame.len()))
    );
    as_packet?;
    let channels = block.channels().map(<[i32]>::to_vec).collect();
    Ok((*block.header().unwrap(), channels))
}
