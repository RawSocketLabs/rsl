//! Pictures of H.264 that are put together bit by bit, so that what they show is known.

use std::fmt::Write as _;
use std::mem;

use media_jpeg::Encoder;
use media_picture::{Edges, Format, Frame, Layout};

use crate::clip::{atom, words};
use crate::movie::Strip;

/// Pictures of 160 by 90 pixels, stored as blocks of 16 by 16 that have one color each. No two of a picture are alike.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stills {
    /// The same everywhere, for blue and red.
    pub(crate) chroma: [u8; 2],

    /// What the stream says of the shape of its pixels.
    pub(crate) aspect: Option<[u16; 2]>,

    /// How the stream says that its colors are stored.
    pub(crate) color: Option<[u8; 3]>,

    /// Whether the stream says that they go from 0 to 255. That is only said along with `color`.
    pub(crate) is_full: bool,

    /// The number of the parameter set that the pictures use.
    pub(crate) set: u32,
}

/// The bits of a unit.
struct Bits(String);

impl Bits {
    /// Those of a number, as many as there are in `size`.
    fn fixed(&mut self, size: usize, number: u32) {
        write!(self.0, "{number:0size$b}").expect("a string has room");
    }

    /// Each as `ue(v)`.
    fn codes<const N: usize>(&mut self, numbers: [u32; N]) {
        for number in numbers {
            let code = format!("{:b}", number + 1);
            self.0 += &"0".repeat(code.len() - 1);
            self.0 += &code;
        }
    }

    /// The unit, whose first byte says what it is.
    fn unit(mut self, first: u8) -> Vec<u8> {
        self.0.push('1');
        while !self.0.len().is_multiple_of(8) {
            self.0.push('0');
        }
        let mut unit = vec![first];
        for byte in self.0.as_bytes().chunks(8) {
            let byte = str::from_utf8(byte).expect("digits");
            let byte = u8::from_str_radix(byte, 2).expect("digits");
            if unit.ends_with(&[0, 0]) && byte <= 3 {
                unit.push(3);
            }
            unit.push(byte);
        }
        unit
    }
}

impl Stills {
    /// Blocks in a row, and rows of them. Of the last row, six rows of pixels are not shown.
    pub(crate) const BLOCKS: (u32, u32) = (10, 6);

    pub(crate) const GRAY: Self = Self {
        chroma: [128; 2],
        aspect: None,
        color: Some([1, 1, 1]),
        is_full: false,
        set: 0,
    };

    /// How bright a block of a picture is: from 16 to 235.
    pub(crate) fn luma(id: u32, (column, row): (u32, u32)) -> u8 {
        u8::try_from(16 + (id * 61 + column * 7 + row * 31) % 220).expect("a byte")
    }

    fn sequence_set(self) -> Vec<u8> {
        let mut bits = Bits(String::new());
        // Baseline at level 3.0.
        bits.fixed(24, 0x42_C0_1E);
        // Pictures are shown in the order they are decoded, and may refer to one.
        bits.codes([0, 0, 2, 1]);
        bits.fixed(1, 0);
        bits.codes([Self::BLOCKS.0 - 1, Self::BLOCKS.1 - 1]);
        bits.fixed(3, 0b111);
        bits.codes([0, 0, 0, 3]);
        bits.fixed(1, 1);
        bits.fixed(1, self.aspect.is_some().into());
        if let Some([across, down]) = self.aspect {
            bits.fixed(8, 255);
            bits.fixed(16, across.into());
            bits.fixed(16, down.into());
        }
        bits.fixed(2, self.color.is_some().into());
        if let Some(numbers) = self.color {
            bits.fixed(3, 0b101);
            bits.fixed(1, self.is_full.into());
            bits.fixed(1, 1);
            for number in numbers {
                bits.fixed(8, number.into());
            }
        }
        bits.fixed(6, 0);
        bits.unit(0x67)
    }

    /// `avcC`
    pub(crate) fn setup(self) -> Vec<u8> {
        let mut picture = Bits(String::new());
        picture.codes([self.set, 0]);
        picture.fixed(2, 0);
        picture.codes([0, 0, 0]);
        picture.fixed(3, 0);
        picture.codes([0, 0, 0]);
        picture.fixed(3, 0);
        let sets = [self.sequence_set(), picture.unit(0x68)];
        let sets = sets.map(|set| {
            let size = u8::try_from(set.len()).expect("small");
            [&[1, 0, size][..], &set].concat()
        });
        // Sizes have four bytes. The upper bits of the number of sets are ones.
        let mut setup = [&[1, 0x42, 0xC0, 0x1E, 0xFF], &sets.concat()[..]].concat();
        setup[5] |= 0xE0;
        setup
    }

    /// A picture as it is in a sample, without anything after this many blocks.
    pub(crate) fn picture_until(self, id: u32, count: u32) -> Vec<u8> {
        let mut bits = Bits(String::new());
        bits.codes([0, 7, self.set]);
        bits.fixed(4, 0);
        bits.codes([0]);
        bits.fixed(2, 0);
        bits.codes([0]);
        for block in 0..count {
            // One whose samples are stored as they are.
            bits.codes([25]);
            let place = (block % Self::BLOCKS.0, block / Self::BLOCKS.0);
            self.block(&mut bits, id, place);
        }
        Self::sized(&bits.unit(0x65))
    }

    /// The samples of a block.
    fn block(self, bits: &mut Bits, id: u32, place: (u32, u32)) {
        while !bits.0.len().is_multiple_of(8) {
            bits.0.push('0');
        }
        let samples = [
            (Self::luma(id, place), 256),
            (self.chroma[0], 64),
            (self.chroma[1], 64),
        ];
        for (sample, count) in samples {
            bits.0 += &format!("{sample:08b}").repeat(count);
        }
    }

    /// A picture as a JPEG image.
    pub(crate) fn jpeg(id: u32) -> Vec<u8> {
        Self::jpeg_of(|x, y| [Self::luma(id, (x / 16, y / 16)); 3])
    }

    /// A JPEG image of the same size, whose pixels have these values of red, green and blue.
    pub(crate) fn jpeg_of(color: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let frame = Frame::<u8>::new(
            Format::new(160, 90, Layout::Rgb, 8),
            Edges::default(),
            1 << 20,
        );
        let mut frame = frame.expect("small");
        for plane in 0..3 {
            for (y, row) in (0..).zip(frame.stored_mut(plane).rows_mut()) {
                for (x, sample) in (0..).zip(row) {
                    *sample = color(x, y)[plane];
                }
            }
        }
        let encoder = Encoder::new(100).expect("a quality");
        encoder.encode(&frame.into()).expect("8 bits")
    }

    /// Makes every sample of `strip` a JPEG image, also those that are no keyframes.
    pub(crate) fn jpegs(codec: [u8; 4], strip: Strip) -> Strip {
        let mut strip = strip.with_codec(codec, &[]);
        for (id, sample) in (0..).zip(&mut strip.samples) {
            sample.body = Self::jpeg(id);
        }
        strip
    }

    /// The start of a picture that needs another one, as it is in a sample.
    pub(crate) fn dependent() -> Vec<u8> {
        Self::sized(&Self::GRAY.start_of_dependent(1, true).unit(0x41))
    }

    /// `number` counts the pictures since the last keyframe that others need.
    fn start_of_dependent(self, number: u32, is_needed: bool) -> Bits {
        let mut bits = Bits(String::new());
        bits.codes([0, 5, self.set]);
        bits.fixed(4, number % 16);
        bits.fixed(2, 0);
        if is_needed {
            bits.fixed(1, 0);
        }
        bits.codes([0]);
        bits
    }

    /// A picture as it is in a sample, of which one column of blocks is that of picture `id`. The others are as in the
    /// last one that others need.
    fn column(self, id: u32, number: u32, is_needed: bool) -> Vec<u8> {
        let mut bits = self.start_of_dependent(number, is_needed);
        let mut skipped = 0;
        for row in 0..Self::BLOCKS.1 {
            for column in 0..Self::BLOCKS.0 {
                if column != id % Self::BLOCKS.0 {
                    skipped += 1;
                    continue;
                }
                bits.codes([mem::take(&mut skipped), 30]);
                self.block(&mut bits, id, (column, row));
            }
        }
        if skipped > 0 {
            bits.codes([skipped]);
        }
        Self::sized(&bits.unit(if is_needed { 0x41 } else { 0x01 }))
    }

    /// A unit after its size.
    pub(crate) fn sized(unit: &[u8]) -> Vec<u8> {
        let size = u32::try_from(unit.len()).expect("small");
        [&words(&[size])[..], unit].concat()
    }

    pub(crate) fn picture(self, id: u32) -> Vec<u8> {
        self.picture_until(id, Self::BLOCKS.0 * Self::BLOCKS.1)
    }

    /// Makes all of `strip` be of these. Those that are no keyframes change one column each: the next one from the left,
    /// starting with that of their number. No other depends on those that are `unneeded`.
    pub(crate) fn chained(self, strip: Strip, unneeded: &[usize]) -> Strip {
        let mut strip = self.of(strip, &[]);
        let mut number = 0;
        for (id, sample) in (0..).zip(&mut strip.samples) {
            if sample.is_key {
                number = 0;
                continue;
            }
            let is_needed = !unneeded.contains(&(id as usize));
            sample.body = self.column(id, number + 1, is_needed);
            number += u32::from(is_needed);
        }
        strip
    }

    /// Which picture each column of picture `id` is of, in a strip that is [`chained`](Self::chained).
    pub(crate) fn columns(strip: &Strip, unneeded: &[usize], id: usize) -> Vec<u32> {
        let mut columns = vec![0; Self::BLOCKS.0 as usize];
        for (each, sample) in strip.samples[..=id].iter().enumerate() {
            let number = u32::try_from(each).expect("few");
            if sample.is_key {
                columns = vec![number; Self::BLOCKS.0 as usize];
            } else if each == id || !unneeded.contains(&each) {
                columns[each % Self::BLOCKS.0 as usize] = number;
            }
        }
        columns
    }

    /// Makes the keyframes of `strip` be of these, and the rest what can't be decoded. `atoms` come before the setup.
    pub(crate) fn of(self, strip: Strip, atoms: &[u8]) -> Strip {
        let atoms = [atoms, &atom(*b"avcC", &self.setup())].concat();
        let mut strip = strip.with_codec(*b"avc1", &atoms);
        for (id, sample) in (0..).zip(&mut strip.samples) {
            if sample.is_key {
                sample.body = self.picture(id);
            }
        }
        strip
    }
}
