//! Writes JPEG files of any kind that the standard allows, from numbers that are given.

use std::f64::consts::{FRAC_1_SQRT_2, PI};

use crate::file::ORDER;

/// A small file of libjpeg, which writes the usual codes unless it is told not to.
const USUAL: &[u8] = include_bytes!("usual.jpg");

/// Numbers that look random.
#[derive(Clone)]
pub(crate) struct Random(pub(crate) u64);

impl Random {
    pub(crate) fn next(&mut self) -> u64 {
        // The generator is called SplitMix64.
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mixed = (self.0 ^ self.0 >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let mixed = (mixed ^ mixed >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ mixed >> 31
    }

    /// One that is less than `end`.
    pub(crate) fn below(&mut self, end: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(end).unwrap()).unwrap()
    }
}

/// How many codes there are of each number of bits from 1 on, and their values.
#[derive(Clone, Debug)]
pub(crate) struct Table {
    lengths: [u8; 16],
    values: Vec<u8>,
}

impl Table {
    /// One with codes of 2 to 16 bits for these values, which get them in a random order.
    fn random(mut values: Vec<u8>, random: &mut Random) -> Self {
        for index in 1..values.len() {
            values.swap(index, random.below(index + 1));
        }
        // Some have a number of bits of their own, from 2 on. All others share the next one that has enough.
        let most = random.below(9).min(values.len() - 1);
        let mut lengths = [0; 16];
        lengths[1..=most].fill(1);
        let rest = values.len() - most;
        let size = (most + 1..=16).find(|size| (1 << (size - most)) > rest);
        lengths[size.unwrap() - 1] += u8::try_from(rest).unwrap();
        Self { lengths, values }
    }

    /// The codes that everyone knows, as libjpeg writes them: for the first number and the others, for brightness and
    /// color.
    pub(crate) fn usual() -> [[Self; 2]; 2] {
        let mut tables = Vec::new();
        let mut rest = USUAL;
        while let Some(start) = rest.windows(3).position(|bytes| bytes == [0xFF, 0xC4, 0]) {
            let length = usize::from(rest[start + 3]);
            let data = &rest[start + 4..start + 2 + length];
            tables.push((data[0], Self::read(&data[1..])));
            rest = &rest[start + 2 + length..];
        }
        tables.sort_by_key(|&(number, _)| number);
        let [first, second, third, fourth] = <[_; 4]>::try_from(tables).unwrap();
        assert_eq!([first.0, second.0, third.0, fourth.0], [0, 1, 0x10, 0x11]);
        [[first.1, second.1], [third.1, fourth.1]]
    }

    fn read(data: &[u8]) -> Self {
        let (lengths, values) = data.split_at(16);
        Self {
            lengths: lengths.try_into().unwrap(),
            values: values.to_vec(),
        }
    }

    /// The code for a value, and how many bits it has (annex C).
    fn code(&self, value: u8) -> (u32, u32) {
        let index = self.values.iter().position(|&own| own == value);
        let mut index = index.expect("a code for the value");
        let mut next = 0;
        for (size, &count) in (1..).zip(&self.lengths) {
            if index < usize::from(count) {
                return (next + u32::try_from(index).unwrap(), size);
            }
            index -= usize::from(count);
            next = (next + u32::from(count)) * 2;
        }
        unreachable!("each value has a code");
    }
}

/// The data of a scan.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    byte: u8,
    count: u32,
}

impl Bits {
    fn put(&mut self, value: u32, size: u32) {
        for at in (0..size).rev() {
            self.byte = self.byte << 1 | u8::from(value >> at & 1 == 1);
            self.count += 1;
            if self.count == 8 {
                self.bytes.push(self.byte);
                if self.byte == 0xFF {
                    self.bytes.push(0);
                }
                self.count = 0;
            }
        }
    }

    /// Writes these bits and forgets them.
    fn put_all(&mut self, bits: &mut Vec<u32>) {
        bits.drain(..).for_each(|bit| self.put(bit, 1));
    }

    /// Writes numbers, of which some bits are left out, for the first time (figure G.3).
    fn first(&mut self, codes: &Table, numbers: &[i32], run: &mut Run) {
        let mut zeros = 0;
        for &number in numbers {
            let (size, bits) = Self::number(number);
            if size == 0 {
                zeros += 1;
                continue;
            }
            run.finish(codes, self);
            while zeros > 15 {
                let (code, length) = codes.code(0xF0);
                self.put(code, length);
                zeros -= 16;
            }
            let (code, length) = codes.code(zeros << 4 | size);
            self.put(code, length);
            self.put(bits, size.into());
            zeros = 0;
        }
        if zeros > 0 {
            run.count += 1;
            if run.count == run.most {
                run.finish(codes, self);
            }
        }
    }

    /// Writes one more bit of numbers, which is the lowest one of these (figure G.7).
    fn finer(&mut self, codes: &Table, numbers: &[i32], run: &mut Run) {
        // Behind the last new one, zeros need no codes.
        let last = numbers.iter().rposition(|number| number.abs() == 1);
        let mut zeros = 0;
        let mut own = Vec::new();
        for (place, &number) in numbers.iter().enumerate() {
            if number == 0 {
                zeros += 1;
                continue;
            }
            while zeros > 15 && Some(place) <= last {
                run.finish(codes, self);
                let (code, length) = codes.code(0xF0);
                self.put(code, length);
                self.put_all(&mut own);
                zeros -= 16;
            }
            if number.abs() > 1 {
                own.push(number.unsigned_abs() & 1);
                continue;
            }
            run.finish(codes, self);
            let (code, length) = codes.code(zeros << 4 | 1);
            self.put(code, length);
            self.put(u32::from(number > 0), 1);
            self.put_all(&mut own);
            zeros = 0;
        }
        if zeros > 0 || !own.is_empty() {
            run.count += 1;
            run.bits.append(&mut own);
            if run.count == run.most {
                run.finish(codes, self);
            }
        }
    }

    /// Fills the last byte with ones.
    fn finish(&mut self) {
        while self.count > 0 {
            self.put(1, 1);
        }
    }

    /// How many bits a number has, and those (tables F.1 and F.2).
    fn number(number: i32) -> (u8, u32) {
        let size = 32 - number.unsigned_abs().leading_zeros();
        let least = if number < 0 { (1 << size) - 1 } else { 0 };
        (
            u8::try_from(size).unwrap(),
            (number + least).cast_unsigned(),
        )
    }

    fn block(&mut self, [first, others]: [&Table; 2], block: &[i32; 64], last: &mut i32) {
        let (size, bits) = Self::number(block[0] - *last);
        *last = block[0];
        let (code, length) = first.code(size);
        self.put(code, length);
        self.put(bits, size.into());
        let mut zeros = 0;
        for place in &ORDER[1..] {
            let (size, bits) = Self::number(block[*place]);
            if size == 0 {
                zeros += 1;
                continue;
            }
            while zeros > 15 {
                let (code, length) = others.code(0xF0);
                self.put(code, length);
                zeros -= 16;
            }
            let (code, length) = others.code(zeros << 4 | size);
            self.put(code, length);
            self.put(bits, size.into());
            zeros = 0;
        }
        if zeros > 0 {
            let (code, length) = others.code(0);
            self.put(code, length);
        }
    }
}

/// A scan of an image that gets finer from scan to scan (section G.1.1.1).
#[derive(Clone, Debug)]
pub(crate) struct Pass {
    pub(crate) planes: Vec<usize>,

    /// The first and the last of the numbers in it, in the order of the file.
    pub(crate) band: (usize, usize),

    /// How many of the lowest bits were missing before. 0 if all were.
    pub(crate) high: u8,

    /// How many are missing after it.
    pub(crate) low: u8,
}

impl Pass {
    /// Scans that together have all numbers of so many planes. Several planes come together only if they `can_share`.
    pub(crate) fn random(planes: usize, can_share: bool, random: &mut Random) -> Vec<Self> {
        // How many bits of each number are missing. It is `None` before the first scan with it.
        let mut missing = vec![[None; 64]; planes];
        let mut passes = Vec::new();
        while missing.iter().flatten().any(|&bits| bits != Some(0)) {
            let mut open: Vec<_> = (0..planes)
                .flat_map(|plane| (0..64).map(move |place| (plane, place)))
                .filter(|&(plane, place)| missing[plane][place] != Some(0))
                .collect();
            // The first numbers have to come first.
            if missing.iter().any(|plane| plane[0].is_none()) {
                open.retain(|&(plane, place)| place == 0 && missing[plane][0].is_none());
            }
            let (plane, start) = open[random.below(open.len())];
            let before = missing[plane][start];
            let mut shared = vec![plane];
            let mut last = start;
            if start == 0 {
                let others = (0..planes).filter(|&other| other != plane);
                let alike = others.filter(|&other| missing[other][0] == before);
                if can_share && random.below(2) == 0 {
                    shared.extend(alike);
                    shared.sort_unstable();
                }
            } else {
                let is_whole = passes.len() > 20 || random.below(3) == 0;
                while last < 63
                    && missing[plane][last + 1] == before
                    && (is_whole || random.below(8) > 0)
                {
                    last += 1;
                }
            }
            let low = match before {
                Some(bits) => bits - 1,
                None if passes.len() > 20 => 0,
                None => [0, 0, 1, 2, 3, 13][random.below(6)],
            };
            for &plane in &shared {
                missing[plane][start..=last].fill(Some(low));
            }
            passes.push(Self {
                planes: shared,
                band: (start, last),
                high: before.unwrap_or(0),
                low,
            });
        }
        passes
    }
}

/// Blocks in a row that have no more numbers in a scan.
struct Run {
    /// How many there are so far.
    count: u32,

    /// How many there may be.
    most: u32,

    /// The next bits of the numbers in them that were not 0 before.
    bits: Vec<u32>,
}

impl Run {
    /// Writes it, and starts another one (figures G.4 and G.8).
    fn finish(&mut self, codes: &Table, to: &mut Bits) {
        if self.count > 0 {
            let size = self.count.ilog2();
            let (code, length) = codes.code(to_byte(size << 4));
            to.put(code, length);
            to.put(self.count - (1 << size), size);
            to.put_all(&mut self.bits);
        }
        self.count = 0;
    }
}

/// What a file has of a plane.
#[derive(Clone, Debug)]
pub(crate) struct Plane {
    /// How many blocks are in a unit, across and down.
    pub(crate) blocks: (usize, usize),

    /// What the file calls it.
    pub(crate) name: u8,

    /// Which table of steps and which codes it has.
    pub(crate) table: usize,

    /// How many blocks are in a row.
    pub(crate) across: usize,

    /// How many steps each number of each block is, rows first. There are enough blocks for whole units.
    pub(crate) numbers: Vec<[i32; 64]>,
}

/// An image, and how to write it.
#[derive(Clone, Debug)]
pub(crate) struct Image {
    pub(crate) width: usize,

    pub(crate) height: usize,

    pub(crate) planes: Vec<Plane>,

    /// How large the steps are, rows first.
    pub(crate) steps: [[i32; 64]; 4],

    /// The codes for the first number of each block and for the others.
    pub(crate) codes: [[Table; 2]; 2],

    /// Whether the file has the codes.
    pub(crate) has_codes: bool,

    /// Which planes are in each scan.
    pub(crate) scans: Vec<Vec<usize>>,

    /// The scans instead of those, if it gets finer from one to the next.
    pub(crate) passes: Vec<Pass>,

    /// How many blocks in a row may have a single code that says that they have no more numbers.
    pub(crate) longest: u32,

    /// How many units come between two restart markers, or 0.
    pub(crate) interval: usize,

    /// Segments that come after the start.
    pub(crate) added: Vec<u8>,
}

/// How much of a wave the sample at a place has.
pub(crate) fn cosine(wave: usize, place: usize) -> f64 {
    let scale = if wave == 0 { FRAC_1_SQRT_2 } else { 1.0 };
    let angle = f64::from(u8::try_from((2 * place + 1) * wave).unwrap());
    (angle * PI / 16.0).cos() * scale / 2.0
}

/// A segment with this marker.
pub(crate) fn segment(marker: u8, data: &[u8]) -> Vec<u8> {
    let length = u16::try_from(data.len() + 2).unwrap().to_be_bytes();
    [&[0xFF, marker], &length[..], data].concat()
}

impl Image {
    /// One of random blocks, for planes with this many blocks in each unit. All are in one scan.
    pub(crate) fn random(
        (width, height): (usize, usize),
        blocks: &[(usize, usize)],
        random: &mut Random,
    ) -> Self {
        // Coarse ones have to leave some numbers, and the finest ones have the largest.
        let steps = [0; 4].map(|_| {
            let most = [1, 4, 30, 255, 600][random.below(5)];
            [0; 64].map(|_| i32::try_from(1 + random.below(most)).unwrap())
        });
        let cosines: [[f64; 8]; 8] =
            std::array::from_fn(|wave| std::array::from_fn(|place| cosine(wave, place)));
        let across = blocks.iter().map(|blocks| blocks.0).max().unwrap();
        let down = blocks.iter().map(|blocks| blocks.1).max().unwrap();
        let mut planes = Vec::new();
        for (index, &own) in blocks.iter().enumerate() {
            let table = random.below(4);
            let units = if blocks.len() == 1 {
                (width.div_ceil(8), height.div_ceil(8))
            } else {
                let units = (width.div_ceil(8 * across), height.div_ceil(8 * down));
                (units.0 * own.0, units.1 * own.1)
            };
            let mut numbers = Vec::new();
            for _ in 0..units.0 * units.1 {
                numbers.push(Self::block(&steps[table], &cosines, random));
            }
            planes.push(Plane {
                blocks: own,
                name: u8::try_from(index + 1).unwrap(),
                table,
                across: units.0,
                numbers,
            });
        }
        let all: Vec<u8> = (1..=10)
            .flat_map(|size| (0..16).map(move |zeros| zeros << 4 | size))
            // The rest of a block or of several is 0, and 16 zeros.
            .chain((0..16).map(|size| size << 4))
            .collect();
        let codes = [(0..=11).collect(), all]
            .map(|values: Vec<u8>| [0; 2].map(|_| Table::random(values.clone(), random)));
        Self {
            width,
            height,
            planes,
            steps,
            codes,
            has_codes: true,
            scans: vec![(0..blocks.len()).collect()],
            passes: Vec::new(),
            longest: 1,
            interval: 0,
            added: Vec::new(),
        }
    }

    /// The numbers of a block of samples that change by a random amount.
    fn block(steps: &[i32; 64], cosines: &[[f64; 8]; 8], random: &mut Random) -> [i32; 64] {
        let kind = random.below(8);
        let (middle, away) = (random.below(256), [1, 2, 20, 200][random.below(4)]);
        let mut samples = [[0.0; 8]; 8];
        for sample in samples.as_flattened_mut() {
            let value = match kind {
                // Only the largest and smallest ones, and all the same.
                0 => 255 * random.below(2),
                1 => middle,
                _ => (middle + random.below(away)).min(255),
            };
            *sample = f64::from(u8::try_from(value).unwrap()) - 128.0;
        }
        std::array::from_fn(|place| {
            let (v, u) = (place / 8, place % 8);
            let rows = samples.iter().zip(cosines);
            let rows = rows.map(|(row, _)| row.iter().zip(cosines[u]).map(|(a, b)| a * b).sum());
            let sum: f64 = rows
                .zip(cosines[v])
                .map(|(row, b): (f64, f64)| row * b)
                .sum();
            #[expect(clippy::cast_possible_truncation, reason = "at most 1024")]
            let number = (sum / f64::from(steps[place])).round() as i32;
            // Others can't be written (table F.2).
            if place == 0 {
                number
            } else {
                number.clamp(-1023, 1023)
            }
        })
    }

    /// The samples of a plane that are shown, before they are rounded or cut off, and how many are in a row.
    pub(crate) fn samples(&self, plane: usize) -> (Vec<f64>, usize) {
        let most = |of: fn(&Plane) -> usize| self.planes.iter().map(of).max().unwrap();
        let (across, down) = (most(|plane| plane.blocks.0), most(|plane| plane.blocks.1));
        let own = &self.planes[plane];
        let steps = &self.steps[own.table];
        let width = (self.width * own.blocks.0).div_ceil(across);
        let height = (self.height * own.blocks.1).div_ceil(down);
        let mut samples = vec![0.0; width * height];
        for (index, block) in own.numbers.iter().enumerate() {
            let (left, top) = (8 * (index % own.across), 8 * (index / own.across));
            let waves: Vec<(usize, f64)> = (0..64)
                .filter(|&place| block[place] != 0)
                .map(|place| (place, f64::from(block[place]) * f64::from(steps[place])))
                .collect();
            for (y, x) in (0..64).map(|at| (at / 8, at % 8)) {
                if left + x < width && top + y < height {
                    let sum: f64 = waves
                        .iter()
                        .map(|&(place, wave)| wave * cosine(place / 8, y) * cosine(place % 8, x))
                        .sum();
                    samples[(top + y) * width + left + x] = 128.0 + sum;
                }
            }
        }
        (samples, width)
    }

    /// The header for the image, without its marker.
    pub(crate) fn header(&self) -> Vec<u8> {
        let [width, height] =
            [self.width, self.height].map(|size| u16::try_from(size).unwrap().to_be_bytes());
        let count = u8::try_from(self.planes.len()).unwrap();
        let mut header = [&[8], &height[..], &width, &[count]].concat();
        for plane in &self.planes {
            let blocks = plane.blocks.0 << 4 | plane.blocks.1;
            header.extend([plane.name, to_byte(blocks), to_byte(plane.table)]);
        }
        header
    }

    /// The whole file.
    pub(crate) fn file(&self) -> Vec<u8> {
        let mut file = vec![0xFF, 0xD8];
        file.extend(&self.added);
        for (number, steps) in (0..).zip(&self.steps) {
            let is_wide = steps.iter().any(|&step| step > 255);
            let mut data = vec![u8::from(is_wide) << 4 | number];
            for place in ORDER {
                let step = u16::try_from(steps[place]).unwrap().to_be_bytes();
                data.extend(&step[usize::from(!is_wide)..]);
            }
            file.extend(segment(0xDB, &data));
        }
        let kind = if self.passes.is_empty() { 0xC1 } else { 0xC2 };
        file.extend(segment(kind, &self.header()));
        if self.has_codes {
            // All tables can be in one segment.
            let mut data = Vec::new();
            for (kind, tables) in (0..).zip(&self.codes) {
                for (number, table) in (0..).zip(tables) {
                    data.push(kind << 4 | number);
                    data.extend(table.lengths);
                    data.extend(&table.values);
                }
            }
            file.extend(segment(0xC4, &data));
        }
        if self.interval > 0 {
            let interval = u16::try_from(self.interval).unwrap();
            file.extend(segment(0xDD, &interval.to_be_bytes()));
        }
        for scan in &self.scans {
            if self.passes.is_empty() {
                file.extend(self.scan(scan, [0, 63, 0], &self.data(scan)));
            }
        }
        for pass in &self.passes {
            file.extend(self.pass(pass));
        }
        file.extend([0xFF, 0xD9]);
        file
    }

    /// One of the scans that make an image finer.
    pub(crate) fn pass(&self, pass: &Pass) -> Vec<u8> {
        let (start, last) = pass.band;
        let band = [to_byte(start), to_byte(last), pass.high << 4 | pass.low];
        self.scan(&pass.planes, band, &self.data_of(pass))
    }

    /// A scan with this end of its header.
    fn scan(&self, scan: &[usize], band: [u8; 3], parts: &[Vec<u8>]) -> Vec<u8> {
        let mut data = vec![to_byte(scan.len())];
        for &plane in scan {
            let plane = &self.planes[plane];
            data.extend([plane.name, to_byte(plane.table % 2 * 0x11)]);
        }
        data.extend(band);
        let mut scan = segment(0xDA, &data);
        for (number, part) in parts.iter().enumerate() {
            if number > 0 {
                scan.extend([0xFF, 0xD0 + to_byte((number - 1) % 8)]);
            }
            scan.extend(part);
        }
        scan
    }

    /// The parts of the data of a scan of an image that gets finer.
    fn data_of(&self, pass: &Pass) -> Vec<Vec<u8>> {
        let mut parts = Vec::new();
        let mut bits = Bits::default();
        let units = self.units(&pass.planes);
        let interval = if self.interval == 0 {
            units.len()
        } else {
            self.interval
        };
        let (start, end) = pass.band;
        for part in units.chunks(interval) {
            let mut last = [0; 3];
            let mut run = Run {
                count: 0,
                most: self.longest,
                bits: Vec::new(),
            };
            let mut others = None;
            for &(index, block) in part.iter().flatten() {
                let plane = &self.planes[index];
                let numbers = &plane.numbers[block];
                let codes = [0, 1].map(|kind: usize| &self.codes[kind][plane.table % 2]);
                if start == 0 {
                    // Only here, negative ones are not cut off towards 0.
                    let number = numbers[0] >> pass.low;
                    if pass.high > 0 {
                        bits.put(number.cast_unsigned() & 1, 1);
                        continue;
                    }
                    let (size, change) = Bits::number(number - last[index]);
                    last[index] = number;
                    let (code, length) = codes[0].code(size);
                    bits.put(code, length);
                    bits.put(change, size.into());
                    continue;
                }
                others = Some(codes[1]);
                let numbers: Vec<_> = ORDER[start..=end]
                    .iter()
                    .map(|&place| numbers[place] / (1 << pass.low))
                    .collect();
                if pass.high == 0 {
                    bits.first(codes[1], &numbers, &mut run);
                } else {
                    bits.finer(codes[1], &numbers, &mut run);
                }
            }
            if let Some(codes) = others {
                run.finish(codes, &mut bits);
            }
            bits.finish();
            parts.push(std::mem::take(&mut bits.bytes));
        }
        parts
    }

    /// The same as far as it is known after these scans.
    pub(crate) fn after(&self, passes: &[Pass]) -> Self {
        // All of the bits that a number can have.
        const NEVER: u8 = 31;
        let mut known = self.clone();
        for (index, plane) in known.planes.iter_mut().enumerate() {
            let mut missing = [NEVER; 64];
            for pass in passes.iter().filter(|pass| pass.planes.contains(&index)) {
                missing[pass.band.0..=pass.band.1].fill(pass.low);
            }
            for block in &mut plane.numbers {
                block[0] = if missing[0] == NEVER {
                    0
                } else {
                    block[0] >> missing[0] << missing[0]
                };
                for (place, missing) in ORDER.into_iter().zip(missing).skip(1) {
                    let one = 1_i64 << missing;
                    let number = i64::from(block[place]) / one * one;
                    block[place] = i32::try_from(number).unwrap();
                }
            }
        }
        known
    }

    /// The parts of the data of a scan that go between markers.
    pub(crate) fn data(&self, scan: &[usize]) -> Vec<Vec<u8>> {
        let mut parts = Vec::new();
        let mut last = [0; 3];
        let mut bits = Bits::default();
        let units = self.units(scan);
        for (number, unit) in units.iter().enumerate() {
            for &(index, block) in unit {
                let plane = &self.planes[index];
                let codes = [0, 1].map(|kind: usize| &self.codes[kind][plane.table % 2]);
                bits.block(codes, &plane.numbers[block], &mut last[index]);
            }
            let is_end = self.interval > 0 && (number + 1) % self.interval == 0;
            if is_end || number + 1 == units.len() {
                bits.finish();
                parts.push(std::mem::take(&mut bits.bytes));
                last = [0; 3];
            }
        }
        parts
    }

    /// The planes and blocks of each unit of a scan (section A.2).
    pub(crate) fn units(&self, scan: &[usize]) -> Vec<Vec<(usize, usize)>> {
        let most = |of: fn(&Plane) -> usize| self.planes.iter().map(of).max().unwrap();
        let (across, down) = (most(|plane| plane.blocks.0), most(|plane| plane.blocks.1));
        if let &[only] = scan {
            let plane = &self.planes[only];
            let width = (self.width * plane.blocks.0).div_ceil(across).div_ceil(8);
            let height = (self.height * plane.blocks.1).div_ceil(down).div_ceil(8);
            let all = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
            return all
                .map(|(x, y)| vec![(only, y * plane.across + x)])
                .collect();
        }
        let mut units = Vec::new();
        for top in 0..self.height.div_ceil(8 * down) {
            for left in 0..self.width.div_ceil(8 * across) {
                let mut unit = Vec::new();
                for &index in scan {
                    let plane = &self.planes[index];
                    let (h, v) = plane.blocks;
                    let own = (0..v).flat_map(|y| (0..h).map(move |x| (x, y)));
                    let block = |(x, y)| (top * v + y) * plane.across + left * h + x;
                    unit.extend(own.map(|at| (index, block(at))));
                }
                units.push(unit);
            }
        }
        units
    }
}

/// A number that fits a byte.
fn to_byte(number: impl TryInto<u8>) -> u8 {
    number.try_into().ok().expect("a small number")
}
