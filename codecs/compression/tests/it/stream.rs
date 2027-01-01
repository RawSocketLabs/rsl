//! Puts DEFLATE streams together, bit by bit, as RFC 1951 describes them. None of it is from the crate.

use crate::random::Random;

/// How far back a repetition can start.
const WINDOW: usize = 32_768;

/// The shortest repetition of each symbol from 257 on, and how many bits are added to it.
const LENGTHS: [(usize, u32); 29] = [
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 0),
    (7, 0),
    (8, 0),
    (9, 0),
    (10, 0),
    (11, 1),
    (13, 1),
    (15, 1),
    (17, 1),
    (19, 2),
    (23, 2),
    (27, 2),
    (31, 2),
    (35, 3),
    (43, 3),
    (51, 3),
    (59, 3),
    (67, 4),
    (83, 4),
    (99, 4),
    (115, 4),
    (131, 5),
    (163, 5),
    (195, 5),
    (227, 5),
    (258, 0),
];

/// The order in which a block gives the lengths of the code for lengths.
const ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// Writes bits, the lowest of each byte first.
#[derive(Default)]
pub(crate) struct Bits {
    pub(crate) bytes: Vec<u8>,
    used: u32,
}

impl Bits {
    /// A number, its lowest bit first.
    pub(crate) fn number(&mut self, value: usize, count: u32) {
        // Up to 42 bits are asked for, all but the first ones 0.
        let value = value as u64;
        for bit in 0..count {
            if self.used == 0 {
                self.bytes.push(0);
            }
            let bit = u8::from(value >> bit & 1 == 1);
            *self.bytes.last_mut().expect("a byte") |= bit << self.used;
            self.used = (self.used + 1) % 8;
        }
    }

    /// A Huffman code, its highest bit first.
    fn code(&mut self, (value, count): (usize, u32)) {
        for bit in (0..count).rev() {
            self.number(value >> bit, 1);
        }
    }

    /// Fills the byte up, with bits that mean nothing.
    fn align(&mut self, random: &mut Random) {
        while self.used != 0 {
            self.number(random.below(2), 1);
        }
    }

    /// A stored block.
    pub(crate) fn stored(&mut self, is_last: bool, bytes: &[u8], random: &mut Random) {
        self.number(usize::from(is_last), 3);
        self.align(random);
        self.number(bytes.len(), 16);
        self.number(!bytes.len(), 16);
        self.bytes.extend_from_slice(bytes);
    }
}

/// What a compressed block is made of.
#[derive(Clone, Copy)]
enum Item {
    Byte(u8),
    Repeat { length: usize, distance: usize },
    End,
}

impl Item {
    /// The symbol, and the number that is added to it with its bits.
    fn length(self) -> (usize, usize, u32) {
        let length = match self {
            Self::Byte(byte) => return (usize::from(byte), 0, 0),
            Self::End => return (256, 0, 0),
            Self::Repeat { length, .. } => length,
        };
        let index = LENGTHS.iter().rposition(|&(base, _)| base <= length);
        let index = index.expect("at least 3");
        let (base, extra) = LENGTHS[index];
        (257 + index, length - base, extra)
    }

    /// The same for the distance, if there is one.
    fn distance(self) -> Option<(usize, usize, u32)> {
        let Self::Repeat { distance, .. } = self else {
            return None;
        };
        let mut base = 1;
        for symbol in 0..30 {
            let extra = u32::try_from(symbol / 2_usize).expect("small");
            let extra = extra.saturating_sub(1);
            if distance < base + (1 << extra) {
                return Some((symbol, distance - base, extra));
            }
            base += 1 << extra;
        }
        unreachable!("a distance over 32,768")
    }
}

/// The bits of each symbol, from how many each has.
fn codes(lengths: &[u32]) -> Vec<(usize, u32)> {
    let mut codes = vec![(0, 0); lengths.len()];
    let mut next = 0;
    for length in 1..=15 {
        for (symbol, _) in lengths.iter().enumerate().filter(|(_, of)| **of == length) {
            codes[symbol] = (next, length);
            next += 1;
        }
        next <<= 1;
    }
    codes
}

/// Random numbers of bits, up to `most`, for a code with at least these symbols.
fn lengths(random: &mut Random, used: &[bool], most: u32) -> Vec<u32> {
    let mut symbols: Vec<usize> = (0..used.len())
        .filter(|&symbol| used[symbol] || random.once_in(8))
        .collect();
    for place in 0..used.len() {
        if symbols.len() >= 2 {
            break;
        }
        if !symbols.contains(&place) {
            symbols.push(place);
        }
    }

    // Every step makes two sequences of bits out of one, so that none is left over.
    let mut leaves = vec![0];
    let is_deep = random.once_in(2);
    while leaves.len() < symbols.len() {
        let place = if is_deep && !random.once_in(4) {
            leaves.len() - 1
        } else {
            random.below(leaves.len())
        };
        let left = symbols.len() - leaves.len();
        if leaves[place] < most && room(&leaves, most) > left {
            leaves[place] += 1;
            leaves.push(leaves[place]);
        } else {
            // Then the shortest one always does.
            let place = (0..leaves.len()).min_by_key(|&place| leaves[place]);
            let place = place.expect("a leaf");
            leaves[place] += 1;
            leaves.push(leaves[place]);
        }
    }
    let mut lengths = vec![0; used.len()];
    for symbol in symbols {
        let place = random.below(leaves.len());
        lengths[symbol] = leaves.swap_remove(place);
    }
    lengths
}

/// How many more leaves there can be.
fn room(leaves: &[u32], most: u32) -> usize {
    leaves.iter().map(|&leaf| (1 << (most - leaf)) - 1).sum()
}

/// Writes the lengths of both codes, repeating some of them in short.
fn describe(bits: &mut Bits, literals: &[u32], distances: &[u32], random: &mut Random) {
    let all: Vec<usize> = [literals, distances]
        .concat()
        .iter()
        .map(|&length| usize::try_from(length).expect("small"))
        .collect();
    let mut items = Vec::new();
    let mut place = 0;
    while place < all.len() {
        let length = all[place];
        let run = all[place..]
            .iter()
            .take_while(|&&other| other == length)
            .count();
        let before = place.checked_sub(1).map(|before| all[before]);
        let (item, count) = if length == 0 && run >= 11 && !random.once_in(4) {
            let count = 11 + random.below(run.min(138) - 10);
            ((18, count - 11, 7), count)
        } else if length == 0 && run >= 3 && !random.once_in(4) {
            let count = 3 + random.below(run.min(10) - 2);
            ((17, count - 3, 3), count)
        } else if before == Some(length) && run >= 3 && !random.once_in(4) {
            let count = 3 + random.below(run.min(6) - 2);
            ((16, count - 3, 2), count)
        } else {
            ((length, 0, 0), 1)
        };
        items.push(item);
        place += count;
    }
    let mut used = [false; 19];
    for &(symbol, _, _) in &items {
        used[symbol] = true;
    }
    let sizes = lengths(random, &used, 7);
    let last = ORDER.iter().rposition(|&symbol| sizes[symbol] > 0);
    let count = (last.expect("a symbol") + 1).max(4);
    bits.number(literals.len() - 257, 5);
    bits.number(distances.len() - 1, 5);
    bits.number(count - 4, 4);
    for &symbol in &ORDER[..count] {
        bits.number(usize::try_from(sizes[symbol]).expect("small"), 3);
    }
    let codes = codes(&sizes);
    for (symbol, more, extra) in items {
        bits.code(codes[symbol]);
        bits.number(more, extra);
    }
}

/// The lengths of the codes for `items`: as few as are needed, or up to `more` that are not.
fn both(random: &mut Random, items: &[Item]) -> (Vec<u32>, Vec<u32>) {
    let mut literals = vec![false; 257 + random.below(30)];
    let mut distances = vec![false; 1 + random.below(30)];
    for &item in items {
        let (symbol, _, _) = item.length();
        literals.resize(literals.len().max(symbol + 1), false);
        literals[symbol] = true;
        if let Some((symbol, _, _)) = item.distance() {
            distances.resize(distances.len().max(symbol + 1), false);
            distances[symbol] = true;
        }
    }
    let literals = lengths(random, &literals, 15);
    let count = distances.iter().filter(|&&used| used).count();
    let distances = if count <= 1 && random.once_in(2) {
        // A single distance has one bit, and none at all have none.
        distances.iter().map(|&used| u32::from(used)).collect()
    } else {
        distances.resize(distances.len().max(2), false);
        lengths(random, &distances, 15)
    };
    (literals, distances)
}

/// A random stream, and what it stands for.
pub(crate) fn random(random: &mut Random) -> (Vec<u8>, Vec<u8>) {
    let mut bits = Bits::default();
    let mut output = Vec::new();
    let blocks = 1 + random.below(5);
    for block in 1..=blocks {
        let is_last = block == blocks;
        if random.once_in(4) {
            let size = random.below_either(8, 65_536, 300);
            let bytes: Vec<u8> = (0..size).map(|_| random.byte()).collect();
            bits.stored(is_last, &bytes, random);
            output.extend(bytes);
            continue;
        }
        let mut items = Vec::new();
        let kinds = 1 + random.below(256);
        let count = random.below_either(8, 5000, 200);
        for _ in 0..count {
            let farthest = output.len().min(WINDOW);
            if farthest == 0 || random.once_in(2) {
                let byte = random.below(kinds).to_le_bytes()[0];
                output.push(byte);
                items.push(Item::Byte(byte));
                continue;
            }
            let length = match random.below(8) {
                0 => 258,
                1 => 3 + random.below(256),
                _ => 3 + random.below(10),
            };
            let distance = match random.below(4) {
                0 => farthest,
                1 => 1 + random.below(farthest),
                _ => 1 + random.below(farthest.min(20)),
            };
            for _ in 0..length {
                output.push(output[output.len() - distance]);
            }
            items.push(Item::Repeat { length, distance });
        }
        items.push(Item::End);

        bits.number(usize::from(is_last), 1);
        let (literals, distances) = if random.once_in(3) {
            bits.number(1, 2);
            let mut literals = vec![8; 288];
            literals[144..256].fill(9);
            literals[256..280].fill(7);
            (literals, vec![5; 32])
        } else {
            bits.number(2, 2);
            let (literals, distances) = both(random, &items);
            describe(&mut bits, &literals, &distances, random);
            (literals, distances)
        };
        let (literals, distances) = (codes(&literals), codes(&distances));
        for item in items {
            let (symbol, more, extra) = item.length();
            bits.code(literals[symbol]);
            bits.number(more, extra);
            if let Some((symbol, more, extra)) = item.distance() {
                bits.code(distances[symbol]);
                bits.number(more, extra);
            }
        }
    }
    (bits.bytes, output)
}
