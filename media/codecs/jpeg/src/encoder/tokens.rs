//! What is written of each block (section F.1.2).

use alloc::vec::Vec;
use core::array;
use core::ops::{BitAnd, BitOr, Shl, Shr};

use super::codes::{Codes, Counts};

/// Everything that is written of an image, in order. The codes for it depend on how often each thing is there, so all of
/// it has to be known before the first can be written.
#[derive(Clone, Debug)]
pub(crate) struct Tokens {
    /// What is written.
    all: Vec<Token>,

    /// How often each value is there, for each of the tables.
    counts: [Counts; 4],

    /// The first number of the block before, for each plane.
    last: [i32; 3],
}

/// A value that has a code, and bits that are written after it as they are.
#[derive(Clone, Copy, Debug)]
struct Token {
    /// Which table the code comes from, as in [`Tokens::codes`].
    table: u8,

    /// The value. Its lower half says how many bits come after the code.
    value: u8,

    /// These bits.
    bits: u16,
}

impl Tokens {
    /// None so far.
    pub(crate) const fn new() -> Self {
        Self {
            all: Vec::new(),
            counts: [const { Counts::new() }; 4],
            last: [0; 3],
        }
    }

    /// Adds a block of a plane. None of its numbers is larger than 1023, or the first one than 1024.
    pub(crate) fn add(&mut self, plane: usize, block: &[i32; 64]) {
        let table = if plane == 0 { 0 } else { 2 };
        let [first, others @ ..] = block;
        // The first number is much like that of the block before.
        self.put(table, 0, first - self.last[plane]);
        self.last[plane] = *first;

        let mut zeros = 0;
        for &number in others {
            if number == 0 {
                zeros += 1;
                continue;
            }
            while zeros > 15 {
                // 16 zeros without a number after them.
                self.put(table + 1, 15, 0);
                zeros -= 16;
            }
            self.put(table + 1, zeros, number);
            zeros = 0;
        }
        if zeros > 0 {
            // The rest is zeros.
            self.put(table + 1, 0, 0);
        }
    }

    /// Adds a number with this many zeros before it.
    fn put(&mut self, table: u8, zeros: u8, number: i32) {
        let size = number.unsigned_abs().bit_width();
        // Numbers below zero are one less, so that their first bit is 0 where that of the others is 1.
        let number = if number < 0 { number - 1 } else { number };
        let bits = number.bitand(1_i32.shl(size) - 1);
        // Neither can be too large, as a number has at most 11 bits.
        let (size, bits) = (
            u8::try_from(size).unwrap_or(0),
            u16::try_from(bits).unwrap_or(0),
        );
        let value = zeros.shl(4_u32).bitor(size);
        self.counts[usize::from(table)].add(value);
        self.all.push(Token { table, value, bits });
    }

    /// The best codes: for the first number of each block and for the others, both for brightness and then for color.
    pub(crate) fn codes(&self) -> [Codes; 4] {
        array::from_fn(|table| self.counts[table].codes())
    }

    /// Writes everything with these codes.
    pub(crate) fn write(&self, codes: &[Codes; 4], output: &mut Vec<u8>) {
        let mut bits = Bits {
            held: 0,
            count: 0,
            output,
        };
        for token in &self.all {
            let (code, size) = codes[usize::from(token.table)].code(token.value);
            bits.put(code, size);
            bits.put(token.bits, token.value.bitand(0x0F));
        }
        // The last byte is filled up with ones.
        bits.put(0x7F, 7);
    }
}

/// Writes bits, the highest of each byte first.
struct Bits<'a> {
    /// The bits that don't fill a byte yet are the lowest ones here.
    held: u32,

    /// How many those are.
    count: u8,

    /// Where the others are.
    output: &'a mut Vec<u8>,
}

impl Bits<'_> {
    /// Writes the lowest `count` bits of a number that has no others.
    fn put(&mut self, bits: u16, count: u8) {
        self.held = self.held.shl(count).bitor(u32::from(bits));
        self.count += count;
        while self.count >= 8 {
            self.count -= 8;
            let [.., byte] = self.held.shr(self.count).to_be_bytes();
            self.output.push(byte);
            if byte == 0xFF {
                // Without this, it could be taken for the start of a marker (section B.1.1.5).
                self.output.push(0);
            }
        }
    }
}
