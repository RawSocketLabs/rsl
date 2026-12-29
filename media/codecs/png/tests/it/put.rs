//! Writes PNG files of all kinds, also such that no encoder makes. Nothing is compressed, so that it is known which bytes
//! of a file are which row.

use proptest::prelude::*;

/// The samples of an image, and how it is stored.
#[derive(Clone, Debug)]
pub(crate) struct Image {
    pub width: usize,
    pub height: usize,

    /// The number of the standard for what a pixel is made of: 0, 2, 3, 4 or 6.
    pub kind: u8,

    pub bits: u8,

    pub is_interlaced: bool,

    /// Those of each pixel together, row by row.
    pub samples: Vec<u16>,

    /// The filters of the rows, over and over.
    pub filters: Vec<u8>,

    /// The sizes of the chunks that the rows are in, over and over.
    pub parts: Vec<usize>,

    /// Chunks between the header and the rows.
    pub notes: Vec<([u8; 4], Vec<u8>)>,
}

/// A row of a file.
pub(crate) struct Row {
    /// Which pass it belongs to.
    pub pass: usize,

    /// The columns of its pixels.
    pub columns: Vec<usize>,

    /// The row of the image that it is a part of.
    pub y: usize,
}

/// The first column and row of each pass, and how far apart they are.
pub(crate) const PASSES: [[usize; 4]; 7] = [
    [0, 0, 8, 8],
    [4, 0, 8, 8],
    [0, 4, 4, 8],
    [2, 0, 4, 4],
    [0, 2, 2, 4],
    [1, 0, 2, 2],
    [0, 1, 1, 2],
];

/// What every file starts with.
pub(crate) const START: &[u8] = b"\x89PNG\r\n\x1a\n";

impl Image {
    /// How many samples a pixel has.
    pub(crate) fn count(kind: u8) -> usize {
        [1, 0, 3, 1, 2, 0, 4][usize::from(kind)]
    }

    /// One with these samples, stored in the most simple way.
    pub(crate) fn new(size: (usize, usize), kind: u8, bits: u8, samples: Vec<u16>) -> Self {
        assert_eq!(samples.len(), size.0 * size.1 * Self::count(kind));
        Self {
            width: size.0,
            height: size.1,
            kind,
            bits,
            is_interlaced: false,
            samples,
            filters: vec![0],
            parts: vec![usize::MAX],
            notes: Vec::new(),
        }
    }

    /// The samples of a pixel.
    pub(crate) fn pixel(&self, x: usize, y: usize) -> &[u16] {
        let count = Self::count(self.kind);
        &self.samples[(y * self.width + x) * count..][..count]
    }

    /// The rows of the file, in their order.
    pub(crate) fn rows(&self) -> Vec<Row> {
        let passes = if self.is_interlaced {
            &PASSES[..]
        } else {
            &[[0, 0, 1, 1]]
        };
        let mut rows = Vec::new();
        for (pass, &[left, top, across, down]) in passes.iter().enumerate() {
            let columns: Vec<usize> = (left..self.width).step_by(across).collect();
            if !columns.is_empty() {
                rows.extend((top..self.height).step_by(down).map(|y| Row {
                    pass,
                    columns: columns.clone(),
                    y,
                }));
            }
        }
        rows
    }

    /// The bytes of each row, filtered, with the number of the filter in front.
    pub(crate) fn lines(&self) -> Vec<Vec<u8>> {
        let step = (Self::count(self.kind) * usize::from(self.bits)).div_ceil(8);
        let mut above: Vec<u8> = Vec::new();
        let mut last = 0;
        let mut filters = self.filters.iter().cycle();
        let rows = self.rows().into_iter().map(|Row { pass, columns, y }| {
            // The first row of a pass has none above.
            if pass != last {
                above.clear();
                last = pass;
            }
            let samples = columns.iter().flat_map(|&x| self.pixel(x, y));
            let row = self.packed(samples);
            above.resize(row.len(), 0);
            let filter = *filters.next().expect("no end");
            let mut line = vec![filter];
            for (index, &byte) in row.iter().enumerate() {
                let before = |bytes: &[u8]| index.checked_sub(step).map_or(0, |at| bytes[at]);
                let [a, b, c] = [before(&row), above[index], before(&above)].map(i32::from);
                let guess = match filter {
                    1 => a,
                    2 => b,
                    3 => i32::midpoint(a, b),
                    4 => {
                        // The first one that is the closest.
                        let near = |&other: &i32| (a + b - c - other).abs();
                        [a, b, c].into_iter().min_by_key(near).expect("three")
                    }
                    _ => 0,
                };
                line.push(byte.wrapping_sub(guess.to_le_bytes()[0]));
            }
            above.clone_from(&row);
            line
        });
        rows.collect()
    }

    /// Samples as the bytes of a row.
    fn packed<'a>(&self, samples: impl Iterator<Item = &'a u16>) -> Vec<u8> {
        let places = || (0..self.bits).rev();
        let bits = samples.flat_map(|sample| places().map(move |place| sample >> place & 1 == 1));
        let bits: Vec<bool> = bits.collect();
        let bytes = bits.chunks(8).map(|bits| {
            // What is left of the last byte can be anything.
            let bits = bits.iter().copied().chain([true; 8]).take(8);
            bits.fold(0, |byte, bit| byte << 1 | u8::from(bit))
        });
        bytes.collect()
    }

    /// The header.
    pub(crate) fn header(&self) -> Vec<u8> {
        let sizes = [self.width, self.height].map(|size| u32::try_from(size).expect("small"));
        let mut header: Vec<u8> = sizes.iter().flat_map(|size| size.to_be_bytes()).collect();
        header.extend([self.bits, self.kind, 0, 0, self.is_interlaced.into()]);
        header
    }

    /// The file with these bytes instead of the compressed rows.
    pub(crate) fn file_with(&self, stream: &[u8]) -> Vec<u8> {
        let mut file = START.to_vec();
        put(&mut file, *b"IHDR", &self.header());
        for (kind, data) in &self.notes {
            put(&mut file, *kind, data);
        }
        let mut rest = stream;
        for &size in self.parts.iter().cycle() {
            let (part, following) = rest.split_at(size.min(rest.len()));
            put(&mut file, *b"IDAT", part);
            rest = following;
            if rest.is_empty() {
                break;
            }
        }
        put(&mut file, *b"IEND", &[]);
        file
    }

    /// The file.
    pub(crate) fn file(&self) -> Vec<u8> {
        self.file_with(&stored(&self.lines().concat()))
    }

    /// The first chunk of this kind that is put before the rows.
    pub(crate) fn note(&self, kind: [u8; 4]) -> Option<&[u8]> {
        let note = self.notes.iter().find(|(other, _)| *other == kind);
        note.map(|(_, data)| &data[..])
    }

    /// The bytes of red, green, blue and alpha that programs should show for a pixel, or those of gray and alpha.
    /// Without anything in the file that makes some of them transparent, there is no alpha.
    pub(crate) fn shown(&self, x: usize, y: usize) -> Vec<u16> {
        let pixel = self.pixel(x, y);
        let most = (1_u32 << self.bits) - 1;
        let alphas = self.note(*b"tRNS");
        if self.kind == 3 {
            let index = usize::from(pixel[0]);
            let colors = self.note(*b"PLTE").expect("colors");
            let mut shown: Vec<u16> = colors[3 * index..][..3]
                .iter()
                .copied()
                .map(u16::from)
                .collect();
            shown.extend(alphas.map(|all| all.get(index).map_or(255, |&alpha| alpha.into())));
            return shown;
        }
        let largest = if self.bits == 16 { u16::MAX } else { 255 };
        let scale = |&sample: &u16| {
            let scaled = u32::from(sample) * u32::from(largest) / most;
            u16::try_from(scaled).expect("small")
        };
        let mut shown: Vec<u16> = pixel.iter().map(scale).collect();
        if let Some(key) = alphas.filter(|_| self.kind < 4) {
            let key = key.as_chunks::<2>().0.iter();
            let key: Vec<u32> = key
                .map(|&bytes| u32::from(u16::from_be_bytes(bytes)) & most)
                .collect();
            let is_same = pixel.iter().copied().map(u32::from).eq(key);
            shown.push(if is_same { 0 } else { largest });
        }
        shown
    }
}

/// Appends a chunk.
pub(crate) fn put(file: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    file.extend(u32::try_from(data.len()).expect("small").to_be_bytes());
    let checked = [&kind, data].concat();
    file.extend(&checked);
    file.extend(checksum(&checked).to_be_bytes());
}

/// The checksum of section 5.5, bit by bit.
fn checksum(bytes: &[u8]) -> u32 {
    let mut sum = u32::MAX;
    for byte in bytes {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            sum = if sum % 2 == 1 {
                sum >> 1 ^ 0xedb8_8320
            } else {
                sum >> 1
            };
        }
    }
    !sum
}

/// These bytes as a zlib stream that doesn't compress them: RFC 1950 and section 3.2.4 of RFC 1951.
pub(crate) fn stored(bytes: &[u8]) -> Vec<u8> {
    let mut stream = vec![0x78, 0x01];
    let mut parts = bytes.chunks(65_535).peekable();
    while let Some(part) = parts.next() {
        let size = u16::try_from(part.len()).expect("small");
        stream.push(parts.peek().is_none().into());
        stream.extend(size.to_le_bytes());
        stream.extend((!size).to_le_bytes());
        stream.extend(part);
    }
    let (mut a, mut b) = (1, 0);
    for &byte in bytes {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    stream.extend((b << 16 | a).to_be_bytes());
    stream
}

/// Images of all kinds, of up to so many columns and rows.
pub(crate) fn images(most: usize) -> impl Strategy<Value = Image> {
    let kinds = prop_oneof![
        (Just(0), prop::sample::select(vec![1, 2, 4, 8, 16])),
        (Just(2), prop::sample::select(vec![8, 16])),
        (Just(3), prop::sample::select(vec![1, 2, 4, 8])),
        (Just(4), prop::sample::select(vec![8, 16])),
        (Just(6), prop::sample::select(vec![8, 16])),
    ];
    let shape = (1..=most, 1..=most, kinds, any::<bool>(), 1..=256_usize);
    shape.prop_flat_map(|(width, height, (kind, bits), is_interlaced, colors)| {
        let most = (1_u32 << bits) - 1;
        // There can be more colors than the samples have numbers for.
        let samples = if kind == 3 {
            most.min(u32::try_from(colors - 1).expect("small"))
        } else {
            most
        };
        let samples = u16::try_from(samples).expect("16 bits");
        let count = width * height * Image::count(kind);
        // Few different ones, so that some are transparent.
        let samples = prop_oneof![
            prop::collection::vec(0..=samples, count),
            prop::collection::vec(prop_oneof![Just(0), Just(samples)], count),
        ];
        let alphas = match kind {
            0 => prop::collection::vec(any::<u8>(), 2).boxed(),
            2 => prop::collection::vec(any::<u8>(), 6).boxed(),
            _ => prop::collection::vec(any::<u8>(), 1..=colors).boxed(),
        };
        let zeros = alphas.clone().prop_map(|alphas| vec![0; alphas.len()]);
        let alphas = prop::option::of(prop_oneof![alphas, zeros]);
        let more = (
            prop::collection::vec(any::<u8>(), 3 * colors),
            alphas,
            prop::collection::vec(0..5_u8, 1..9),
            prop::collection::vec(prop_oneof![0..20_usize, 1..2_000_usize], 1..5),
        );
        (samples, more).prop_map(move |(samples, (colors, alphas, filters, mut parts))| {
            let mut image = Image::new((width, height), kind, bits, samples);
            image.is_interlaced = is_interlaced;
            image.filters = filters;
            // Not all of them can be empty.
            parts.push(50);
            image.parts = parts;
            if kind == 3 {
                image.notes.push((*b"PLTE", colors));
            }
            image
                .notes
                .extend(alphas.filter(|_| kind < 4).map(|alphas| (*b"tRNS", alphas)));
            image
        })
    })
}
