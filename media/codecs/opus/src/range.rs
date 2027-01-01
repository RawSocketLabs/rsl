//! Symbols that share bits by how likely they are (RFC 6716 sections 4.1 and 5.1).

mod encoder;

pub(crate) use encoder::RangeEncoder;

use core::ops::{BitAnd, BitOr, Shl, Shr};

/// The range decoder.
///
/// Past the end of the frame it reads zeros, as the encoder leaves those out. The other end of the frame has bits that
/// are stored as they are.
#[derive(Clone, Debug)]
pub(crate) struct RangeDecoder<'a> {
    /// The whole frame.
    bytes: &'a [u8],

    /// How many bytes were taken from the start. This may be more than there are.
    next: usize,

    /// How many bits were taken from the end. This may be more than there are.
    taken: usize,

    /// How many bits were used in all, with those that are only half used.
    used: i32,

    /// The size of the current range. More than [`LEAST`] between two symbols.
    size: u32,

    /// How far below the top of the range the frame is. Less than `size`.
    value: u32,

    /// The last byte that was taken from the start. Its lowest bit was not used yet.
    last: u8,

    /// The size of one part, if [`RangeDecoder::position`] split the range into parts.
    part: u32,

    /// Whether there was a number that is larger than it can be.
    is_damaged: bool,
}

/// The range is enlarged once it is no larger than this.
const LEAST: u32 = 1 << 23;

impl<'a> RangeDecoder<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        let first = bytes.first().copied().unwrap_or(0);
        let mut range = Self {
            bytes,
            next: 1,
            taken: 0,
            used: 9,
            size: 128,
            value: 127 - u32::from(first.shr(1_u32)),
            last: first,
            part: 0,
            is_damaged: false,
        };
        range.refill();
        range
    }

    /// How many bits the frame has.
    pub(crate) fn len(&self) -> i32 {
        i32::try_from(self.bytes.len() * 8).unwrap_or(i32::MAX)
    }

    /// How many bits were used, rounded up.
    pub(crate) fn used(&self) -> i32 {
        self.used - bit_length(self.size)
    }

    /// Whether so many more bits are there.
    pub(crate) fn has(&self, bits: i32) -> bool {
        self.used() + bits <= self.len()
    }

    /// How many eighths of a bit were used, rounded up.
    pub(crate) fn used_eighths(&self) -> i32 {
        eighths(self.used, self.size)
    }

    /// The state that an encoder is in at the same place, if both did the same.
    pub(crate) fn state(&self) -> u32 {
        self.size
    }

    /// Whether something was read that no encoder writes.
    pub(crate) fn is_damaged(&self) -> bool {
        self.is_damaged || self.used() > self.len()
    }

    /// A bit that is set once in 2 to the power of `rarity`.
    pub(crate) fn bit(&mut self, rarity: u32) -> bool {
        let part = self.size.shr(rarity);
        let is_set = self.value < part;
        if is_set {
            self.size = part;
        } else {
            self.value -= part;
            self.size -= part;
        }
        self.refill();
        is_set
    }

    /// One of a few symbols. `after` tells for each how likely those after it are, in parts of 2 to the power of
    /// `bits`. It ends with 0.
    pub(crate) fn symbol(&mut self, after: &[u8], bits: u32) -> u8 {
        let part = self.size.shr(bits);
        let mut top = self.size;
        for (symbol, &after) in (0..).zip(after) {
            let bottom = part * u32::from(after);
            if self.value >= bottom {
                self.value -= bottom;
                self.size = top - bottom;
                self.refill();
                return symbol;
            }
            top = bottom;
        }
        unreachable!("the last is 0")
    }

    /// Splits the range into parts of the same size, of which there are at most 2 to the power of 16, and tells in
    /// which the frame is. [`RangeDecoder::take`] has to follow.
    pub(crate) fn position(&mut self, parts: u32) -> u32 {
        self.part = self.size / parts;
        parts - (self.value / self.part + 1).min(parts)
    }

    /// Takes the symbol that has all parts from `start` until before `end`, out of `parts`.
    pub(crate) fn take(&mut self, start: u32, end: u32, parts: u32) {
        let after = self.part * (parts - end);
        self.value -= after;
        self.size = if start > 0 {
            self.part * (end - start)
        } else {
            self.size - after
        };
        self.refill();
    }

    /// One of 2 or more numbers that are all as likely, from 0 (section 4.1.5).
    pub(crate) fn number(&mut self, count: u32) -> u32 {
        let most = count - 1;
        let low = (32 - most.leading_zeros()).saturating_sub(8);
        let parts = most.shr(low) + 1;
        let high = self.position(parts);
        self.take(high, high + 1, parts);
        if low == 0 {
            return high;
        }
        let number = high.shl(low).bitor(self.raw(low));
        self.is_damaged |= number > most;
        number.min(most)
    }

    /// Up to 25 bits from the end, as they are (section 4.1.4).
    pub(crate) fn raw(&mut self, bits: u32) -> u32 {
        let mut before = self.bytes.iter().rev().skip(self.taken / 8);
        let bytes = [(); 4].map(|()| before.next().copied().unwrap_or(0));
        let bytes = u32::from_le_bytes(bytes).shr(self.taken % 8);
        self.taken += bits as usize;
        self.used += bits.cast_signed();
        bytes.bitand(1_u32.shl(bits) - 1)
    }

    /// Lets the frame end after this many bytes, if it is longer. What comes from the end has to be read later.
    pub(crate) fn cut(&mut self, bytes: usize) {
        self.bytes = &self.bytes[..bytes.min(self.bytes.len())];
    }

    /// Gives up the rest of the frame.
    pub(crate) fn skip_all(&mut self) {
        self.used += self.len() - self.used();
    }

    /// Enlarges the range by whole bytes until it is large enough for any symbol (section 4.1.2.1).
    fn refill(&mut self) {
        while self.size <= LEAST {
            let next = self.bytes.get(self.next).copied().unwrap_or(0);
            let [_, bits] = u16::from_be_bytes([self.last, next])
                .shr(1_u32)
                .to_be_bytes();
            self.size *= 256;
            self.value = self.value * 256 + u32::from(255 - bits);
            self.last = next;
            self.next += 1;
            self.used += 8;
        }
    }
}

/// Identical bit accounting drives both sides' band allocation (section 4.1.6).
fn eighths(used: i32, size: u32) -> i32 {
    let mut length = bit_length(size);
    let mut top = size.shr(length - 16);
    for _ in 0..3 {
        top = top.pow(2).shr(15_u32);
        let is_more = top.shr(16_u32);
        length = length * 2 + is_more.cast_signed();
        top = top.shr(is_more);
    }
    used * 8 - length
}

/// How many bits it takes to write the number.
fn bit_length(number: u32) -> i32 {
    (32 - number.leading_zeros()).cast_signed()
}

#[cfg(test)]
mod tests {
    use super::RangeDecoder;

    /// Frames of ones have the highest of all numbers. Above 256 the lowest bits are by themselves, so that a number
    /// can be larger than the last.
    #[test]
    fn a_number_that_is_too_large_is_damage() {
        for (count, is_damaged) in [(256, false), (299, true), (300, false)] {
            let mut range = RangeDecoder::new(&[0xFF; 8]);
            assert_eq!(range.number(count), count - 1);
            assert_eq!(range.is_damaged(), is_damaged, "of {count}");
        }
    }

    #[test]
    fn more_bits_than_there_are_is_damage() {
        let mut range = RangeDecoder::new(&[0xA5, 0x3C]);
        assert_eq!((range.used(), range.used_eighths()), (1, 8));
        assert_eq!(range.raw(6), 0x3C);
        assert!(range.has(9) && !range.has(10));
        assert_eq!(range.raw(9), 0x94);
        assert!(!range.is_damaged());

        // There is one more, and then only zeros.
        assert_eq!(range.raw(3), 1);
        assert!(range.is_damaged());
    }
}
