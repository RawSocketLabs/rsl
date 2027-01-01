//! Builds FLAC files whose frames store their samples as they are, with checksums of its own.

use std::ops::{BitAnd, BitOr, BitXor, Shl, Shr};

use crate::clip::Clip;

/// How a frame says where it starts, as in table 14 of RFC 9639 and section 9.1.5.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Number {
    Frame(u32),
    Sample(u32),
}

/// What a file is made of.
#[derive(Clone, Debug)]
pub(crate) struct FlacFile {
    pub(crate) rate: u32,
    pub(crate) bits: u8,

    /// The sizes that its frames are said to have.
    pub(crate) blocks: (u16, u16),

    /// How many samples it says that it has. Zero is for unknown.
    pub(crate) samples: u32,
    pub(crate) md5: [u8; 16],
    pub(crate) channels: u8,

    /// Whether its frames say what rate and depth they have.
    pub(crate) is_in_frames: bool,
}

impl FlacFile {
    /// A mono file of 16 bits that is 1000 samples long, one second of them.
    pub(crate) const fn new() -> Self {
        Self {
            rate: 1000,
            bits: 16,
            blocks: (100, 100),
            samples: 1000,
            md5: [0; 16],
            channels: 1,
            is_in_frames: true,
        }
    }

    /// What its stream info holds, as in table 3.
    pub(crate) fn info(&self) -> Vec<u8> {
        // 20 bits for the rate, 3 for the channels, 5 for the depth and 36 for the samples.
        let packed = u64::from(self.rate)
            .shl(44_u32)
            .bitor(u64::from(self.channels - 1).shl(41_u32))
            .bitor(u64::from(self.bits - 1).shl(36_u32))
            .bitor(u64::from(self.samples));
        [
            &self.blocks.0.to_be_bytes()[..],
            &self.blocks.1.to_be_bytes(),
            &[0; 6],
            &packed.to_be_bytes(),
            &self.md5,
        ]
        .concat()
    }

    /// The marker and these blocks, the last of which says that it is.
    pub(crate) fn start(blocks: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let mut bytes = b"fLaC".to_vec();
        for (index, (kind, content)) in blocks.iter().enumerate() {
            let is_last = u8::from(index + 1 == blocks.len());
            let size = u32::try_from(content.len()).expect("small").to_be_bytes();
            bytes.push(is_last.shl(7_u32).bitor(kind));
            bytes.extend(&size[1..]);
            bytes.extend(content);
        }
        bytes
    }

    /// A frame of these channels.
    pub(crate) fn frame(&self, number: Number, channels: &[&[i32]]) -> Vec<u8> {
        let samples = u16::try_from(channels[0].len()).expect("small");
        let (marker, number) = match number {
            Number::Frame(number) => (0xF8, number),
            Number::Sample(number) => (0xF9, number),
        };
        let depth = match self.bits {
            8 => 1_u8,
            16 => 4,
            24 => 6,
            32 => 7,
            bits => panic!("no whole bytes: {bits}"),
        };
        let (rate, depth) = if self.is_in_frames {
            (0xD, depth)
        } else {
            (0, 0)
        };
        let layout = u8::try_from(channels.len() - 1).expect("up to eight");
        // The size of the block and the rate, if it is there, follow the number in two bytes each.
        let mut bytes = vec![0xFF, marker, 0x70 + rate];
        bytes.push(layout.shl(4_u32).bitor(depth.shl(1_u32)));
        // As in UTF-8, but numbers can be larger.
        let digit = |place: u32| u8::try_from(number.shr(6 * place) % 64).expect("six bits");
        if number < 0x80 {
            bytes.push(digit(0) + u8::try_from(number.bitand(0x40)).expect("one bit"));
        } else {
            let more = [0x800, 0x1_0000, 0x20_0000]
                .iter()
                .filter(|&&end| number >= end);
            let more = 1 + u32::try_from(more.count()).expect("few");
            assert!(number < 0x20_0000, "{number} is too large");
            bytes.push(0xFF_u8.shl(7 - more).bitor(digit(more)));
            bytes.extend((0..more).rev().map(|place| 0x80 + digit(place)));
        }
        bytes.extend((samples - 1).to_be_bytes());
        if self.is_in_frames {
            bytes.extend(u16::try_from(self.rate).expect("small").to_be_bytes());
        }
        bytes.push(u8::try_from(remainder(&bytes, 0x07, 8)).expect("eight bits"));
        for channel in channels {
            // Verbatim, and no bits that are always zero.
            bytes.push(0x02);
            for sample in *channel {
                let width = usize::from(self.bits / 8);
                bytes.extend(&sample.to_be_bytes()[4 - width..]);
            }
        }
        let sum = u16::try_from(remainder(&bytes, 0x8005, 16)).expect("sixteen bits");
        bytes.extend(sum.to_be_bytes());
        bytes
    }

    /// Frames of a hundred samples, where each sample is its own position plus one.
    pub(crate) fn counting(&self, frames: u32) -> Vec<Vec<u8>> {
        (0..frames)
            .map(|number| self.frame(Number::Frame(number), &[&count(number * 100, 100)]))
            .collect()
    }

    /// A file of these frames, with nothing else before them than the stream info.
    pub(crate) fn of(&self, frames: &[Vec<u8>]) -> Clip {
        let start = Self::start(&[(0, self.info())]);
        Clip([start, frames.concat()].concat())
    }
}

/// This many samples from this position on, each its own position plus one. None of them is zero.
pub(crate) fn count(from: u32, len: u32) -> Vec<i32> {
    (from..from + len)
        .map(|sample| i32::try_from(sample + 1).expect("small"))
        .collect()
}

/// The remainder of the bytes divided by a polynomial of `width` bits.
fn remainder(bytes: &[u8], polynomial: u32, width: u32) -> u32 {
    let mut sum = 0_u32;
    for byte in bytes {
        for bit in (0..8_u32).rev() {
            let top = sum.shr(width - 1);
            sum = sum.shl(1_u32) % 1_u32.shl(width);
            if top != u32::from(byte.shr(bit).bitand(1)) {
                sum = sum.bitxor(polynomial);
            }
        }
    }
    sum
}
