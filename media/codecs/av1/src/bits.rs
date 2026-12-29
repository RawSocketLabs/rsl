//! Reads the bits of a unit.

use core::ops::{BitAnd, Shl, Shr};

use crate::Error;

/// A place in the body of a unit.
#[derive(Clone)]
pub(crate) struct Bits<'a> {
    /// The whole body.
    bytes: &'a [u8],

    /// How many bits come before this place.
    at: usize,
}

impl<'a> Bits<'a> {
    pub(crate) const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    /// The next 57 bits or more, from the highest one on. Those after the last byte are 0.
    fn ahead(&self) -> u64 {
        let left = self.bytes.get(self.at / 8..).unwrap_or_default();
        let mut word = [0; 8];
        for (to, &byte) in word.iter_mut().zip(left) {
            *to = byte;
        }
        u64::from_be_bytes(word).shl(self.at.bitand(7))
    }

    /// The next `count` bits, of which there are at most 32: `f(n)`. No bits are a 0.
    pub(crate) fn take(&mut self, count: u32) -> Result<u32, Error> {
        debug_assert!(count <= 32, "at most 32 bits at once");
        let value = self.ahead().checked_shr(64 - count).unwrap_or_default();
        let left = self.bytes.len() - self.at / 8;
        // Nothing has more than some hundred bytes of numbers, but tiles follow, whose bits may not be countable.
        let left = left.min(8) * 8 - self.at.bitand(7);
        if count as usize > left {
            return Err(Error::Short);
        }
        self.at += count as usize;
        Ok(u32::try_from(value).unwrap_or(u32::MAX))
    }

    /// The next `count` bits, of which there are at most 8.
    pub(crate) fn byte(&mut self, count: u32) -> Result<u8, Error> {
        Ok(self.take(count)?.to_le_bytes()[0])
    }

    /// The next `count` bits, of which there are at most 16.
    pub(crate) fn short(&mut self, count: u32) -> Result<u16, Error> {
        let [low, high, ..] = self.take(count)?.to_le_bytes();
        Ok(u16::from_le_bytes([low, high]))
    }

    /// The next bit.
    pub(crate) fn flag(&mut self) -> Result<bool, Error> {
        Ok(self.take(1)? == 1)
    }

    /// A number of `count` bits, at most 16, the first of which says that it is negative: `su(n)`.
    pub(crate) fn signed(&mut self, count: u32) -> Result<i16, Error> {
        let value = self.short(count)?.cast_signed();
        let unused = 16 - count;
        Ok(value.shl(unused).shr(unused))
    }

    /// Such a number of 7 bits.
    pub(crate) fn small(&mut self) -> Result<i8, Error> {
        let value = self.byte(7)?.cast_signed();
        Ok(value.shl(1_u32).shr(1_u32))
    }

    /// A number whose length comes first: `uvlc()`.
    pub(crate) fn number(&mut self) -> Result<u32, Error> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros == 32 {
                // More of them mean the same number, which is none that a stream may have.
                return Ok(u32::MAX);
            }
        }
        let more = self.take(zeros)?;
        Ok(1_u32.shl(zeros).wrapping_sub(1) + more)
    }

    /// A number below `count`, which is at least 1. Some of them take one bit less than others: `ns(n)`.
    pub(crate) fn below(&mut self, count: u32) -> Result<u32, Error> {
        let len = count.ilog2() + 1;
        let short = 1_u32.shl(len) - count;
        let value = self.take(len - 1)?;
        if value < short {
            Ok(value)
        } else {
            Ok(value.shl(1_u32) - short + self.take(1)?)
        }
    }

    /// Goes to the start of the next byte, unless this is one (`byte_alignment`).
    pub(crate) fn align(&mut self) -> Result<(), Error> {
        let unused = self.at.wrapping_neg().bitand(7);
        if self.take(u32::from(unused.to_le_bytes()[0]))? == 0 {
            Ok(())
        } else {
            Err(Error::Value("zero_bit"))
        }
    }

    /// Makes sure that nothing follows but a 1 and zeros up to the end (`trailing_bits`).
    pub(crate) fn finish(mut self) -> Result<(), Error> {
        let is_end = self.flag()?;
        let is_end = is_end && self.align().is_ok();
        if is_end && self.rest().iter().all(|&byte| byte == 0) {
            Ok(())
        } else {
            Err(Error::Extra)
        }
    }

    /// The bytes after this place, which has to be the start of one.
    pub(crate) fn rest(&self) -> &'a [u8] {
        debug_assert!(self.at.is_multiple_of(8), "a whole byte");
        self.bytes.get(self.at / 8..).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::Bits;
    use crate::Error;

    #[test]
    fn numbers_are_read_as_section_4_10_says() {
        // 11 is -1 of two bits, and 01 is 1.
        let mut bits = Bits::new(&[0b1101_1000, 0b0001_0000]);
        assert_eq!(bits.signed(2), Ok(-1));
        assert_eq!(bits.signed(2), Ok(1));
        assert_eq!(bits.small(), Ok(-64));
        assert_eq!(bits.take(0), Ok(0));
        assert_eq!(bits.take(6), Err(Error::Short));
        assert_eq!(bits.take(5), Ok(0b1_0000));
        assert_eq!(bits.take(0), Ok(0));

        // 1, 010, 011, 00100
        let mut bits = Bits::new(&[0b1010_0110, 0b0100_0000]);
        for number in 0..4 {
            assert_eq!(bits.number(), Ok(number));
        }
        assert_eq!(bits.number(), Err(Error::Short));
    }

    #[test]
    fn the_longest_numbers_are_read() {
        // 31 zeros, a 1 and 31 bits.
        let bytes = [0, 0, 0, 1, 0xFF, 0xFF, 0xFF, 0xFE];
        assert_eq!(Bits::new(&bytes).number(), Ok(u32::MAX - 1));

        // From 32 zeros on, it is always the same, so that there is no need to look for the 1.
        assert_eq!(Bits::new(&[0, 0, 0, 0]).number(), Ok(u32::MAX));
        assert_eq!(Bits::new(&[0, 0, 0]).number(), Err(Error::Short));
    }

    #[test]
    fn numbers_below_a_limit_take_as_few_bits_as_they_can() {
        // Below 5: 00, 01, 10, 110, 111.
        let mut bits = Bits::new(&[0b0001_1011, 0b0111_0000]);
        for number in 0..5 {
            assert_eq!(bits.below(5), Ok(number));
        }
        // With only one there is nothing to read.
        assert_eq!(Bits::new(&[]).below(1), Ok(0));
        let mut bits = Bits::new(&[0b0110_0000]);
        assert_eq!((bits.below(2), bits.below(4)), (Ok(0), Ok(3)));
    }

    #[test]
    fn a_unit_ends_with_a_1_and_zeros() {
        let after = |count, bytes| {
            let mut bits = Bits::new(bytes);
            bits.take(count).unwrap();
            bits.finish()
        };
        assert_eq!(after(3, &[0b0101_0000]), Ok(()));
        assert_eq!(after(3, &[0b0101_0000, 0, 0]), Ok(()));
        assert_eq!(after(8, &[0b0101_0000, 0x80]), Ok(()));
        assert_eq!(after(7, &[0b0101_0001]), Ok(()));
        assert_eq!(after(4, &[0b0101_0000]), Err(Error::Extra));
        assert_eq!(after(3, &[0b0101_0100]), Err(Error::Extra));
        assert_eq!(after(3, &[0b0101_0000, 0, 1]), Err(Error::Extra));
        assert_eq!(after(8, &[0b0101_0000]), Err(Error::Short));
    }

    #[test]
    fn only_zeros_come_before_the_next_byte() {
        let mut bits = Bits::new(&[0b1010_0000, 0xFF]);
        assert_eq!(bits.align(), Ok(()));
        assert_eq!(bits.take(3), Ok(0b101));
        assert_eq!(bits.align(), Ok(()));
        assert_eq!(bits.take(4), Ok(0b1111));
        assert_eq!(bits.align(), Err(Error::Value("zero_bit")));
    }
}
