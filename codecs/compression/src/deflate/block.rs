//! Collects what goes into a block, and writes it in the shortest of the three ways there are.

use alloc::vec::Vec;
use core::iter;
use core::ops::{BitAnd, BitOr, BitXor, Shl, Shr};

use super::code::MOST_BITS;
use super::finder::{Repetition, SHORTEST};
use super::lengths::{Bits, lengths};
use super::tables::{
    DISTANCE_BITS, DISTANCES, END, FIXED_DISTANCES, FIXED_LITERALS, LENGTH_BITS, LENGTHS, ORDER,
};
use super::writer::Writer;

/// The most items in a block.
pub(super) const MOST: usize = 1 << 15;

/// The most bytes in a block that is not compressed.
pub(super) const MOST_STORED: usize = 65_535;

/// The most bits of the code for the lengths of the codes.
const MOST_SIZE_BITS: usize = 7;

/// What a block is made of.
#[derive(Clone, Copy, Debug)]
enum Item {
    /// A byte.
    Byte(u8),

    /// Bytes that are the same as earlier ones.
    Repetition {
        /// How many, less [`SHORTEST`].
        more: u8,

        /// How far back they are.
        distance: u16,
    },
}

/// A block that is not written yet.
#[derive(Clone, Debug)]
pub(super) struct Block {
    /// What is in it.
    items: Vec<Item>,

    /// How many bytes that stands for.
    length: usize,

    /// How often each symbol for bytes and lengths occurs.
    literals: [u32; END + 1 + LENGTHS.len()],

    /// How often each symbol for distances occurs.
    distances: [u32; DISTANCES.len()],
}

/// A symbol with the bits after it.
#[derive(Clone, Copy, Debug)]
struct Symbol {
    /// The symbol.
    index: usize,

    /// The bits after it.
    more: u16,

    /// How many those are.
    count: u8,
}

impl Block {
    /// One with nothing in it.
    pub(super) fn new() -> Self {
        Self {
            items: Vec::with_capacity(MOST),
            length: 0,
            literals: [0; END + 1 + LENGTHS.len()],
            distances: [0; DISTANCES.len()],
        }
    }

    /// Whether nothing is in it.
    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Whether it is time to write it: when there is no room for two more items.
    pub(super) fn is_full(&self) -> bool {
        self.items.len() + 2 > MOST
    }

    /// How many items there is memory for.
    #[cfg(test)]
    pub(super) const fn capacity(&self) -> usize {
        self.items.capacity()
    }

    /// How many bytes it stands for.
    pub(super) const fn len(&self) -> usize {
        self.length
    }

    /// Adds a byte.
    #[inline]
    pub(super) fn add_byte(&mut self, byte: u8) {
        self.items.push(Item::Byte(byte));
        self.length += 1;
        self.literals[usize::from(byte)] += 1;
    }

    /// Adds a repetition.
    #[inline]
    pub(super) fn add(&mut self, repetition: Repetition) {
        let Repetition { length, distance } = repetition;
        #[expect(clippy::cast_possible_truncation, reason = "both have limits that fit")]
        let (more, distance) = ((length - SHORTEST) as u8, distance as u16);
        self.items.push(Item::Repetition { more, distance });
        self.length += length;
        self.literals[Symbol::of_length(more).index] += 1;
        self.distances[Symbol::of_distance(distance).index] += 1;
    }

    /// Writes it and starts a new one. `bytes` is what it stands for, if there are at most [`MOST_STORED`].
    pub(super) fn write(
        &mut self,
        is_last: bool,
        bytes: Option<&[u8]>,
        writer: &mut Writer,
        output: &mut Vec<u8>,
    ) {
        self.literals[END] = 1;
        let literals = lengths(&self.literals, MOST_BITS);
        let distances = lengths(&self.distances, MOST_BITS);
        let codes = Codes::new(&literals, &distances);

        let own = codes.bits() + self.bits(&literals, &distances);
        let fixed = self.bits(&FIXED_LITERALS, &FIXED_DISTANCES);
        let compressed = own.min(fixed);
        let stored = bytes
            .map(|bytes| (bytes, writer.until_byte(3) as usize + 32 + 8 * bytes.len()))
            .filter(|&(_, bits)| bits <= compressed);
        let expected = 3 + stored.map_or(compressed, |(_, bits)| bits);
        let start = writer.written(output);
        let last = u32::from(is_last);
        if let Some((bytes, _)) = stored {
            store(is_last, bytes, writer, output);
        } else if fixed <= own {
            writer.put(last.bitor(0b010), 3, output);
            self.write_items(&FIXED_LITERALS, &FIXED_DISTANCES, writer, output);
        } else {
            writer.put(last.bitor(0b100), 3, output);
            codes.write(writer, output);
            self.write_items(&literals, &distances, writer, output);
        }
        debug_assert_eq!(writer.written(output) - start, expected);

        self.items.clear();
        self.length = 0;
        self.literals.fill(0);
        self.distances.fill(0);
    }

    /// How many bits it takes with codes of these lengths, without the codes.
    fn bits(&self, literals: &[u8], distances: &[u8]) -> usize {
        let literals = iter::zip(&self.literals, literals);
        let distances = iter::zip(&self.distances, distances);
        let symbols: usize = literals
            .chain(distances)
            .map(|(&count, &bits)| count as usize * usize::from(bits))
            .sum();
        let lengths = iter::zip(&self.literals[END + 1..], &LENGTH_BITS);
        let distances = iter::zip(&self.distances, &DISTANCE_BITS);
        let more: usize = lengths
            .chain(distances)
            .map(|(&count, &bits)| count as usize * usize::from(bits))
            .sum();
        symbols + more
    }

    /// Writes what is in it, and its end.
    fn write_items(
        &self,
        literals: &[u8],
        distances: &[u8],
        writer: &mut Writer,
        output: &mut Vec<u8>,
    ) {
        let literals = Bits::of(literals);
        let distances = Bits::of(distances);
        for &item in &self.items {
            match item {
                Item::Byte(byte) => {
                    let bits = literals[usize::from(byte)];
                    writer.put(u32::from(bits.value), u32::from(bits.count), output);
                }
                Item::Repetition { more, distance } => {
                    Symbol::of_length(more).write(&literals, writer, output);
                    Symbol::of_distance(distance).write(&distances, writer, output);
                }
            }
        }
        let end = literals[END];
        writer.put(u32::from(end.value), u32::from(end.count), output);
    }
}

impl Symbol {
    /// That of a repetition of `more` than [`SHORTEST`] bytes.
    #[inline]
    fn of_length(more: u8) -> Self {
        let index = match more {
            0..8 => usize::from(more),
            // The longest one has its own.
            255 => LENGTHS.len() - 1,
            // Four for each power of two.
            _ => {
                let power = more.ilog2();
                4 * (power as usize - 1) + usize::from(more.shr(power - 2).bitand(3))
            }
        };
        Self {
            index: END + 1 + index,
            #[expect(clippy::cast_possible_truncation, reason = "it is 3")]
            more: u16::from(more) + SHORTEST as u16 - LENGTHS[index],
            count: LENGTH_BITS[index],
        }
    }

    /// That of a distance.
    #[inline]
    fn of_distance(distance: u16) -> Self {
        let less = distance - 1;
        let index = if less < 2 {
            usize::from(less)
        } else {
            // Two for each power of two.
            let power = less.ilog2();
            2 * power as usize + usize::from(less.shr(power - 1).bitand(1))
        };
        Self {
            index,
            more: distance - DISTANCES[index],
            count: DISTANCE_BITS[index],
        }
    }

    /// Writes it with a code. That takes 28 bits at most.
    #[inline]
    fn write(self, code: &[Bits], writer: &mut Writer, output: &mut Vec<u8>) {
        let bits = code[self.index];
        let more = u32::from(self.more).shl(bits.count);
        let count = u32::from(bits.count) + u32::from(self.count);
        writer.put(u32::from(bits.value).bitor(more), count, output);
    }
}

/// Writes a block that is not compressed, of [`MOST_STORED`] bytes at most.
pub(super) fn store(is_last: bool, bytes: &[u8], writer: &mut Writer, output: &mut Vec<u8>) {
    writer.put(u32::from(is_last), 3, output);
    writer.align(output);
    let length = u16::try_from(bytes.len()).expect("invariant: at most MOST_STORED bytes");
    output.extend_from_slice(&length.to_le_bytes());
    output.extend_from_slice(&length.bitxor(u16::MAX).to_le_bytes());
    output.extend_from_slice(bytes);
}

/// What a block says of its codes.
struct Codes {
    /// How many symbols for bytes and lengths there are.
    literals: usize,

    /// How many symbols for distances there are.
    distances: usize,

    /// The lengths of the codes, as symbols of their own code.
    symbols: Vec<Symbol>,

    /// How many bits each symbol of that code has.
    sizes: Vec<u8>,

    /// How many of [`ORDER`] are written.
    count: usize,
}

impl Codes {
    /// Describes codes of these lengths.
    fn new(literals: &[u8], distances: &[u8]) -> Self {
        let literals = without_zeros(literals);
        let distances = without_zeros(distances);
        let mut lengths = Vec::with_capacity(literals.len() + distances.len());
        lengths.extend_from_slice(literals);
        lengths.extend_from_slice(distances);

        let mut symbols = Vec::new();
        for run in lengths.chunk_by(|one, other| one == other) {
            Symbol::add_run(run[0], run.len(), &mut symbols);
        }
        let mut counts = [0; ORDER.len()];
        for symbol in &symbols {
            counts[symbol.index] += 1;
        }
        let sizes = self::lengths(&counts, MOST_SIZE_BITS);
        let used = ORDER
            .iter()
            .rposition(|&symbol| sizes[usize::from(symbol)] > 0);
        Self {
            literals: literals.len(),
            distances: distances.len(),
            symbols,
            sizes,
            count: used.map_or(0, |last| last + 1).max(4),
        }
    }

    /// How many bits [`Codes::write`] writes.
    fn bits(&self) -> usize {
        let symbols = self.symbols.iter();
        let bits = symbols.map(|symbol| usize::from(self.sizes[symbol.index] + symbol.count));
        14 + 3 * self.count + bits.sum::<usize>()
    }

    /// Writes them: RFC 1951, section 3.2.7.
    fn write(&self, writer: &mut Writer, output: &mut Vec<u8>) {
        #[expect(clippy::cast_possible_truncation, reason = "all are below 32")]
        let mut put = |value: usize, count| writer.put(value as u32, count, output);
        put(self.literals - 257, 5);
        put(self.distances - 1, 5);
        put(self.count - 4, 4);
        for &symbol in &ORDER[..self.count] {
            put(usize::from(self.sizes[usize::from(symbol)]), 3);
        }
        let bits = Bits::of(&self.sizes);
        for symbol in &self.symbols {
            symbol.write(&bits, writer, output);
        }
    }
}

impl Symbol {
    /// Adds the symbols for `count` times the same length of a code.
    fn add_run(length: u8, mut count: usize, symbols: &mut Vec<Self>) {
        let mut add = |index, more: usize, count| {
            #[expect(clippy::cast_possible_truncation, reason = "at most 127")]
            let more = more as u16;
            symbols.push(Self { index, more, count });
        };
        if length > 0 {
            // Only once it is known can it be repeated.
            add(usize::from(length), 0, 0);
            count -= 1;
        }
        while count >= 3 {
            let part = if length > 0 {
                let part = count.min(6);
                add(16, part - 3, 2);
                part
            } else if count > 10 {
                let part = count.min(138);
                add(18, part - 11, 7);
                part
            } else {
                add(17, count - 3, 3);
                count
            };
            count -= part;
        }
        for _ in 0..count {
            add(usize::from(length), 0, 0);
        }
    }
}

/// The lengths up to the last symbol that has any bits.
fn without_zeros(lengths: &[u8]) -> &[u8] {
    let last = lengths.iter().rposition(|&length| length > 0);
    &lengths[..last.map_or(0, |last| last + 1)]
}
