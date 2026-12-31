//! Reads the symbols of a tile, which share bits, so that a likely one takes less than one bit (section 8.2).

use core::ops::{BitOrAssign, Not, Shl, ShlAssign, Shr};

use crate::Error;
use crate::tile::cdfs::Cdf;

/// Where the part of the range ends that is for values after one, if `above` is how likely these are and `after` how
/// many there are.
pub(super) fn split(range: u32, above: u16, after: usize) -> u32 {
    let least = 4 * u32::from(after.to_le_bytes()[0]);
    (range.shr(8_u32) * u32::from(above).shr(6_u32)).shr(1_u32) + least
}

/// Reads the symbols of a tile.
///
/// After the last byte come zeros, as in the standard. [`check`](Self::check) tells whether symbols were read from them.
pub(super) struct Symbols<'a> {
    /// All bytes of the tile.
    bytes: &'a [u8],

    /// How many of them are in `window`, counting the zeros after the last one.
    taken: usize,

    /// The highest 16 bits say where in the range the stream is (`SymbolValue`). After them come the next bits of the
    /// stream, each of them inverted.
    window: u64,

    /// How many such bits there are.
    spare: i32,

    /// How large the range is that the next symbol splits: 32768 to 65535 (`SymbolRange`).
    range: u32,

    /// Whether symbols change how likely their values are.
    is_adaptive: bool,
}

impl<'a> Symbols<'a> {
    pub(super) fn new(bytes: &'a [u8], is_adaptive: bool) -> Self {
        let mut symbols = Self {
            bytes,
            taken: 0,
            window: 0,
            spare: -15,
            range: 1 << 15,
            is_adaptive,
        };
        symbols.fill();
        symbols
    }

    /// Takes the next 4 bytes.
    fn fill(&mut self) {
        let left = self.bytes.get(self.taken..).unwrap_or_default();
        let word = if let Some(&word) = left.first_chunk() {
            word
        } else {
            let mut word = [0; 4];
            word[..left.len()].copy_from_slice(left);
            word
        };
        let word = u64::from(u32::from_be_bytes(word).not());
        self.window.bitor_assign(word.shl(16 - self.spare));
        self.spare += 32;
        self.taken += 4;
    }

    /// Goes on with the part of the range from `low` to `high`.
    fn narrow(&mut self, low: u32, high: u32) {
        let range = high - low;
        let shift = range.leading_zeros() - 16;
        self.window -= u64::from(low).shl(48_u32);
        self.window.shl_assign(shift);
        self.range = range.shl(shift);
        self.spare -= shift.cast_signed();
        if self.spare < 0 {
            self.fill();
        }
    }

    /// Where the stream is in the range.
    fn value(&self) -> u32 {
        let [.., low, high] = self.window.to_le_bytes();
        u16::from_le_bytes([low, high]).into()
    }

    /// The next symbol, and makes its value more likely from now on.
    pub(super) fn next<const N: usize>(&mut self, cdf: &mut Cdf<N>) -> usize {
        let place = self.value();
        let mut high = self.range;
        let mut value = 0;
        let mut low = split(self.range, cdf.above(0), N - 1);
        while place < low {
            value += 1;
            high = low;
            low = split(self.range, cdf.above(value), N - 1 - value);
        }
        self.narrow(low, high);
        if self.is_adaptive {
            cdf.adapt(value);
        }
        value
    }

    /// The next symbol that is only yes or no.
    pub(super) fn is(&mut self, cdf: &mut Cdf<2>) -> bool {
        self.next(cdf) == 1
    }

    /// The same if `above` is how likely a yes is, and never changes.
    pub(super) fn is_with(&mut self, above: u16) -> bool {
        let low = split(self.range, above, 1);
        let is_yes = self.value() < low;
        if is_yes {
            self.narrow(0, low);
        } else {
            self.narrow(low, self.range);
        }
        is_yes
    }

    /// The next bit, which is as likely a 0 as a 1.
    pub(super) fn flag(&mut self) -> bool {
        self.is_with(1 << 14)
    }

    /// The next `count` bits as a number: `L(n)`.
    pub(super) fn bits(&mut self, count: u32) -> u32 {
        (0..count).fold(0, |value, _| 2 * value + u32::from(self.flag()))
    }

    /// The same for at most 16 bits.
    pub(super) fn short(&mut self, count: u32) -> u16 {
        let [low, high, ..] = self.bits(count).to_le_bytes();
        u16::from_le_bytes([low, high])
    }

    /// The same for at most 8 bits.
    pub(super) fn byte(&mut self, count: u32) -> u8 {
        self.bits(count).to_le_bytes()[0]
    }

    /// A number below `count`, which is at least 1. Some of them take one bit less than others: `NS(n)`.
    pub(super) fn below(&mut self, count: u32) -> u32 {
        let len = count.ilog2() + 1;
        let short = 1_u32.shl(len) - count;
        let value = self.bits(len - 1);
        if value < short {
            value
        } else {
            2 * value - short + u32::from(self.flag())
        }
    }

    /// A number from `lowest` to `highest` that is likely near `last`. The first part of the range that is told apart has
    /// 2^`bits` numbers (`decode_signed_subexp_with_ref_bool`).
    pub(super) fn near(&mut self, lowest: i32, highest: i32, bits: u32, last: i32) -> i32 {
        let count = (highest - lowest + 1).cast_unsigned();
        let center = (last - lowest).cast_unsigned();
        let value = if 2 * center <= count {
            Self::beside(center, self.distance(count, bits))
        } else {
            let center = count - 1 - center;
            count - 1 - Self::beside(center, self.distance(count, bits))
        };
        value.cast_signed() + lowest
    }

    /// How far a number is from the last one, counted on both sides in turn (`decode_subexp_bool`).
    fn distance(&mut self, count: u32, near: u32) -> u32 {
        let mut start = 0;
        let mut bits = near;
        loop {
            let size = 1_u32.shl(bits);
            if count <= start + 3 * size {
                return start + self.below(count - start);
            }
            if !self.flag() {
                return start + self.bits(bits);
            }
            // The second part is as large as the first one, and each one after that twice as large as the one before.
            bits = if start == 0 { near } else { bits + 1 };
            start += size;
        }
    }

    /// The number at such a distance (`inverse_recenter`).
    fn beside(last: u32, distance: u32) -> u32 {
        if distance > 2 * last {
            distance
        } else if distance % 2 == 1 {
            last - distance.div_ceil(2)
        } else {
            last + distance / 2
        }
    }

    /// The bit where the 1 has to be that marks the end, if no more symbols follow. The 15 bits after it may have been
    /// looked at already.
    fn end(&self) -> usize {
        let spare = usize::try_from(self.spare).unwrap_or_default();
        8 * self.taken - spare - 15
    }

    /// Makes sure that the symbols so far fit into the bytes. If they don't, nothing that follows can make up for it, and
    /// going on would take as long as the frame is large, however few bytes there are.
    pub(super) fn check(&self) -> Result<(), Error> {
        if self.end() / 8 < self.bytes.len() {
            Ok(())
        } else {
            Err(Error::Short)
        }
    }

    /// Makes sure that the symbols end where the bytes do (`exit_symbol`).
    pub(super) fn finish(self) -> Result<(), Error> {
        let (byte, bit) = (self.end() / 8, self.end() % 8);
        let Some((&last, zeros)) = self.bytes.get(byte..).and_then(<[u8]>::split_first) else {
            return Err(Error::Short);
        };
        if last.shl(bit) == 0x80_u8 && zeros.iter().all(|&byte| byte == 0) {
            Ok(())
        } else {
            Err(Error::Value("trailing_bit"))
        }
    }
}
