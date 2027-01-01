//! The Huffman codes of RFC 1951, section 3.2.2.

use alloc::vec;
use alloc::vec::Vec;
use core::ops::{BitAnd, BitOr, Shl, Shr};

use super::Error;
use super::bits::Bits;

/// The most bits a symbol can have.
pub(super) const MOST_BITS: usize = 15;

/// Symbols of up to this many bits are looked up at once.
const QUICK_BITS: u32 = 10;

/// Bits that stand for symbols.
#[derive(Clone, Debug)]
pub(super) struct Code {
    /// For the next [`QUICK_BITS`] bits: the symbol times 16, plus how many bits it has. 0 if it has more of them.
    quick: Vec<u16>,

    /// The symbols that have any bits, shorter ones first.
    symbols: Vec<u16>,

    /// How many symbols there are of each number of bits.
    counts: [u16; MOST_BITS + 1],
}

/// Whether a code can have sequences of bits that stand for nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Gaps {
    /// No.
    Never,

    /// Only if there is a single symbol, of one bit.
    WithOne,

    /// As with one symbol, or if there is none at all.
    WithOneOrNone,
}

impl Code {
    /// The code whose symbols have these numbers of bits, of which 0 stands for none.
    pub(super) fn new(lengths: &[u8], gaps: Gaps) -> Result<Self, Error> {
        let mut counts = [0_u16; MOST_BITS + 1];
        for &length in lengths {
            counts[usize::from(length)] += 1;
        }
        counts[0] = 0;

        // How many sequences of bits have no symbol yet, of those that are as long as the symbols looked at.
        let mut free = 1_u32;
        for &count in &counts[1..] {
            free = (free * 2)
                .checked_sub(u32::from(count))
                .ok_or(Error::Code)?;
        }
        let used = counts.iter().sum::<u16>();
        let is_allowed = match gaps {
            Gaps::Never => false,
            Gaps::WithOne => used == 1 && counts[1] == 1,
            Gaps::WithOneOrNone => used == 0 || used == 1 && counts[1] == 1,
        };
        if free > 0 && !is_allowed {
            return Err(Error::Code);
        }

        // Where the symbols of each number of bits start, and the bits of the first of them.
        let mut starts = [0_u16; MOST_BITS + 1];
        let mut firsts = [0_u16; MOST_BITS + 1];
        for bits in 1..=MOST_BITS {
            starts[bits] = starts[bits - 1] + counts[bits - 1];
            firsts[bits] = (firsts[bits - 1] + counts[bits - 1]).shl(1_u32);
        }

        let mut symbols = vec![0; usize::from(used)];
        let mut quick = vec![0; 1_usize.shl(QUICK_BITS)];
        for (symbol, &length) in (0_u16..).zip(lengths) {
            if length == 0 {
                continue;
            }
            let bits = usize::from(length);
            symbols[usize::from(starts[bits])] = symbol;
            starts[bits] += 1;
            let sequence = firsts[bits];
            firsts[bits] += 1;
            if u32::from(length) <= QUICK_BITS {
                // The highest bit comes first in the stream, and is the lowest one there.
                let start = usize::from(sequence.reverse_bits().shr(16 - u32::from(length)));
                let entry = symbol.shl(4_u32).bitor(u16::from(length));
                for place in quick[start..].iter_mut().step_by(1_usize.shl(length)) {
                    *place = entry;
                }
            }
        }
        Ok(Self {
            quick,
            symbols,
            counts,
        })
    }

    /// The next symbol. `None` if its bits are not all there.
    #[inline]
    pub(super) fn next(&self, bits: &mut Bits) -> Result<Option<usize>, Error> {
        #[expect(clippy::cast_possible_truncation, reason = "the mask leaves 10 bits")]
        let place = bits.peek() as usize & ((1 << QUICK_BITS) - 1);
        let entry = self.quick[place];
        if entry == 0 {
            return self.next_long(bits);
        }
        let length = u32::from(entry.bitand(15));
        Ok(bits.skip(length).map(|()| usize::from(entry.shr(4_u32))))
    }

    /// The next symbol, which has more than [`QUICK_BITS`] bits, or is none.
    #[cold]
    fn next_long(&self, bits: &mut Bits) -> Result<Option<usize>, Error> {
        let mut rest = bits.peek();
        let mut sequence = 0_usize;
        let mut first = 0_usize;
        let mut index = 0_usize;
        for (length, &count) in (1_u32..).zip(&self.counts[1..]) {
            if length > bits.held() {
                return Ok(None);
            }
            sequence = sequence.shl(1_u32).bitor(usize::from(rest.bitand(1) == 1));
            rest = rest.shr(1_u32);
            first = first.shl(1_u32);
            let count = usize::from(count);
            if sequence - first < count {
                let symbol = self.symbols[index + sequence - first];
                return Ok(bits.skip(length).map(|()| usize::from(symbol)));
            }
            index += count;
            first += count;
        }
        Err(Error::Symbol)
    }
}
