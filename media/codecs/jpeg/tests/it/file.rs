//! Takes the files of the encoder apart, and is strict about it: everything has to be as the encoder is meant to write it.

/// The place in a block of each number in the order that they are written in (figure A.6), rows first.
pub(crate) const ORDER: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// What a file says.
pub(crate) struct File {
    pub(crate) width: usize,

    pub(crate) height: usize,

    pub(crate) planes: Vec<Plane>,
}

/// One plane of it.
pub(crate) struct Plane {
    /// How many blocks it has in each part of the image, across and down.
    pub(crate) step: usize,

    /// The size of a step of each number of a block, rows first.
    pub(crate) steps: [i32; 64],

    /// How many blocks are in a row.
    pub(crate) across: usize,

    /// How many steps each number of each block is.
    pub(crate) blocks: Vec<[i32; 64]>,
}

/// The codes of a table: their bits, how many those are, and the values.
type Codes = Vec<(u32, u32, u8)>;

/// The next segment, which has to have this marker: what follows its length.
fn segment<'a>(rest: &mut &'a [u8], marker: u8) -> &'a [u8] {
    let (start, after) = rest.split_at(4);
    assert_eq!(start[..2], [0xFF, marker], "a marker");
    let length = usize::from(u16::from_be_bytes([start[2], start[3]]));
    let (data, after) = after.split_at(length - 2);
    *rest = after;
    data
}

/// The codes of a segment for the table with this number (annex C).
fn codes(segment: &[u8], number: u8) -> Codes {
    assert_eq!(segment[0], number);
    let (lengths, values) = segment[1..].split_at(16);
    let mut values = values.iter();
    let mut codes = Codes::new();
    let mut next = 0;
    for (size, &count) in (1..).zip(lengths) {
        for _ in 0..count {
            codes.push((next, size, *values.next().expect("a value for each code")));
            next += 1;
        }
        assert!(next < 1 << size, "a code with only ones");
        next *= 2;
    }
    assert_eq!(values.next(), None, "no value without a code");
    codes
}

/// The bits of the data.
struct Bits<'a> {
    rest: &'a [u8],
    byte: u8,
    left: u32,
}

impl Bits<'_> {
    fn next(&mut self) -> u32 {
        if self.left == 0 {
            self.byte = self.rest[0];
            self.rest = &self.rest[1..];
            if self.byte == 0xFF {
                assert_eq!(self.rest[0], 0, "no marker in the data");
                self.rest = &self.rest[1..];
            }
            self.left = 8;
        }
        self.left -= 1;
        u32::from(self.byte) >> self.left & 1
    }

    /// The value of the next code.
    fn value(&mut self, codes: &Codes) -> u8 {
        let mut code = 0;
        for size in 1..=16 {
            code = 2 * code + self.next();
            let found = codes
                .iter()
                .find(|entry| (entry.0, entry.1) == (code, size));
            if let Some(&(_, _, value)) = found {
                return value;
            }
        }
        panic!("no such code");
    }

    /// A number of this many bits (tables F.1 and F.2).
    fn number(&mut self, size: u8) -> i32 {
        let bits = (0..size).fold(0, |bits, _| 2 * bits + self.next().cast_signed());
        if size > 0 && bits < 1 << (size - 1) {
            bits - (1 << size) + 1
        } else {
            bits
        }
    }

    /// The next block, whose first number is written as what it is more than `last`.
    fn block(&mut self, [first, others]: &[Codes; 2], last: &mut i32) -> [i32; 64] {
        let mut block = [0; 64];
        let size = self.value(first);
        assert!(size <= 11);
        *last += self.number(size);
        block[0] = *last;
        let mut place = 1;
        while place < 64 {
            let value = self.value(others);
            match (value >> 4, value & 15) {
                (0, 0) => break,
                (15, 0) => place += 16,
                (zeros, size) => {
                    assert!((1..=10).contains(&size));
                    place += usize::from(zeros);
                    block[ORDER[place]] = self.number(size);
                    place += 1;
                    // Then a value for "the rest is zeros" comes, or there is no rest.
                }
            }
        }
        block
    }
}

impl File {
    pub(crate) fn new(mut file: &[u8]) -> Self {
        let rest = &mut file;
        assert_eq!(rest[..2], [0xFF, 0xD8]);
        *rest = &rest[2..];
        assert_eq!(segment(rest, 0xE0), b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0");

        let mut tables = Vec::new();
        while rest[1] == 0xDB {
            let data = segment(rest, 0xDB);
            assert_eq!(
                (data[0], data.len()),
                (u8::try_from(tables.len()).unwrap(), 65)
            );
            let mut table = [0; 64];
            for (&place, &step) in ORDER.iter().zip(&data[1..]) {
                table[place] = step.into();
            }
            tables.push(table);
        }

        let header = segment(rest, 0xC0);
        let [8, h0, h1, w0, w1, count, ref parts @ ..] = *header else {
            panic!("8 bits")
        };
        let [width, height]: [usize; 2] =
            [[w0, w1], [h0, h1]].map(|size| u16::from_be_bytes(size).into());
        assert_eq!(parts.len(), 3 * usize::from(count));
        let step = usize::from(parts[1] >> 4);
        let mut planes: Vec<Plane> = Vec::new();
        for (part, number) in parts.chunks(3).zip(1..) {
            let own = if number == 1 { step } else { 1 };
            assert_eq!(part[..2], [number, u8::try_from(own * 17).unwrap()]);
            assert_eq!(part[2], u8::from(number > 1));
            let across = width.div_ceil(8 * step) * own;
            let down = height.div_ceil(8 * step) * own;
            planes.push(Plane {
                step: own,
                steps: tables[usize::from(part[2])],
                across,
                blocks: vec![[0; 64]; across * down],
            });
        }

        let kinds: Vec<[Codes; 2]> = (0..)
            .take(tables.len())
            .map(|kind| [kind, 0x10 + kind].map(|number| codes(segment(rest, 0xC4), number)))
            .collect();
        let scan: &[u8] = if count == 1 {
            &[1, 1, 0, 0, 63, 0]
        } else {
            &[3, 1, 0, 2, 0x11, 3, 0x11, 0, 63, 0]
        };
        assert_eq!(segment(rest, 0xDA), scan);

        let mut bits = Bits {
            rest,
            byte: 0,
            left: 0,
        };
        let mut last = [0; 3];
        for top in 0..height.div_ceil(8 * step) {
            for left in 0..width.div_ceil(8 * step) {
                for (number, plane) in planes.iter_mut().enumerate() {
                    for at in 0..plane.step * plane.step {
                        let (x, y) = (at % plane.step, at / plane.step);
                        let row = top * plane.step + y;
                        let index = row * plane.across + left * plane.step + x;
                        let codes = &kinds[usize::from(number > 0)];
                        plane.blocks[index] = bits.block(codes, &mut last[number]);
                    }
                }
            }
        }
        assert!((0..bits.left).all(|_| bits.next() == 1), "ones at the end");
        assert_eq!(bits.rest, [0xFF, 0xD9]);
        Self {
            width,
            height,
            planes,
        }
    }
}
