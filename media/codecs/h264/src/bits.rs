//! Reads the bits of a unit.

use core::ops::{BitAnd, Shl, Shr};

use crate::Error;
use crate::decoder::codes::Codes;

/// A place in the payload of a unit, from which emulation prevention bytes are gone.
#[derive(Clone)]
pub(crate) struct Bits<'a> {
    bytes: &'a [u8],

    /// How many bits come before this place.
    at: usize,

    /// Where the bit is that ends the payload (`rbsp_stop_one_bit`): the last one that is set.
    end: usize,
}

impl<'a> Bits<'a> {
    /// Bytes from which on a payload is refused, so that its bits can be counted with 32 bits as well. Not even the
    /// largest picture without any compression needs as many.
    const MOST: usize = 1 << 28;

    /// # Errors
    ///
    /// [`Error::Short`] if no bit is set, so that there is no end, and [`Error::Long`] for a payload that no unit needs.
    pub(crate) fn new(payload: &'a [u8]) -> Result<Self, Error> {
        if payload.len() >= Self::MOST {
            return Err(Error::Long(payload.len()));
        }
        let last = payload.iter().rposition(|&byte| byte != 0);
        let last = last.ok_or(Error::Short)?;
        Ok(Self {
            bytes: &payload[..=last],
            at: 0,
            end: last * 8 + 7 - payload[last].trailing_zeros() as usize,
        })
    }

    /// Whether anything comes before the end (`more_rbsp_data`).
    pub(crate) const fn is_more(&self) -> bool {
        self.at < self.end
    }

    /// Makes sure that nothing does.
    pub(crate) fn finish(&self) -> Result<(), Error> {
        if self.is_more() {
            Err(Error::Extra)
        } else {
            Ok(())
        }
    }

    /// The next 57 bits or more, from the highest one on. Those after the last byte are 0.
    fn ahead(&self) -> u64 {
        let left = self.bytes.get(self.at / 8..).unwrap_or_default();
        let word = left.first_chunk::<8>().copied().unwrap_or_else(|| {
            let mut word = [0; 8];
            for (to, &byte) in word.iter_mut().zip(left) {
                *to = byte;
            }
            word
        });
        u64::from_be_bytes(word).shl(self.at.bitand(7))
    }

    /// Goes past `count` bits, all of which must come before the end.
    fn skip(&mut self, count: u32) -> Result<(), Error> {
        let at = self.at + count as usize;
        if at > self.end {
            return Err(Error::Short);
        }
        self.at = at;
        Ok(())
    }

    /// The next `count` bits, of which there are 1 to 32: `u(n)`.
    pub(crate) fn take(&mut self, count: u32) -> Result<u32, Error> {
        debug_assert!((1..=32).contains(&count), "1 to 32 bits at once");
        let value = self.ahead().shr(64 - count);
        self.skip(count)?;
        // A shift by at least 32 leaves no more.
        Ok(u32::try_from(value).unwrap_or(u32::MAX))
    }

    /// The next `count` bits, of which there are at most 8.
    pub(crate) fn byte(&mut self, count: u32) -> Result<u8, Error> {
        Ok(self.take(count)?.to_le_bytes()[0])
    }

    /// The next 16 bits.
    pub(crate) fn short(&mut self) -> Result<u16, Error> {
        let [low, high, ..] = self.take(16)?.to_le_bytes();
        Ok(u16::from_le_bytes([low, high]))
    }

    /// The next bit.
    pub(crate) fn flag(&mut self) -> Result<bool, Error> {
        Ok(self.take(1)? == 1)
    }

    /// An Exp-Golomb code for a number from 0 on (section 9.1): `ue(v)`. `name` is what to call it if it is longer
    /// than any may be.
    pub(crate) fn number(&mut self, name: &'static str) -> Result<u32, Error> {
        let zeros = self.ahead().leading_zeros();
        if zeros > 31 {
            // Nothing but zeros may also mean that the data ends here.
            self.skip(32)?;
            return Err(Error::Value(name));
        }
        self.skip(zeros)?;
        Ok(self.take(zeros + 1)? - 1)
    }

    /// What the next code of these stands for.
    pub(crate) fn code(&mut self, codes: &Codes, name: &'static str) -> Result<u8, Error> {
        let (length, value) = codes.first(self.ahead());
        self.skip(length.into())?;
        if length == 0 {
            Err(Error::Value(name))
        } else {
            Ok(value)
        }
    }

    /// How many zeros come before the next 1, which is read as well. There may be `most`, which is not over 32.
    pub(crate) fn zeros(&mut self, most: u32, name: &'static str) -> Result<u32, Error> {
        let zeros = self.ahead().leading_zeros();
        if zeros > most {
            // Nothing but zeros may also mean that the data ends here.
            self.skip(most + 1)?;
            return Err(Error::Value(name));
        }
        self.skip(zeros + 1)?;
        Ok(zeros)
    }

    /// The next `count` bits, of which there are at most 57. Those after the last byte are 0, and it is no error to go
    /// past the end.
    pub(crate) fn load(&mut self, count: u32) -> u64 {
        let value = self.ahead().shr(64 - count);
        self.at += count as usize;
        value
    }

    /// Goes back by `count` bits.
    pub(crate) fn back(&mut self, count: u32) {
        self.at -= count as usize;
    }

    /// Makes sure that nothing after the bit that ends the payload was read, but for `more` bits.
    pub(crate) fn check(&self, more: u32) -> Result<(), Error> {
        if self.at > self.end + 1 + more as usize {
            Err(Error::Short)
        } else {
            Ok(())
        }
    }

    /// Makes sure that the bit before this place is the one that ends the payload, and that no byte follows.
    ///
    /// The rest of its byte should be 0 (section 7.3.2.11), but in many slices of x264 the last bit of it is not.
    pub(crate) fn finish_after(&self) -> Result<(), Error> {
        self.check(0)?;
        let stop = self.at.saturating_sub(1);
        let byte = self.bytes.get(stop / 8).copied().unwrap_or_default();
        let is_stop = byte.shl(stop.bitand(7)).bitand(0x80) != 0;
        if !is_stop || self.end / 8 > stop / 8 {
            Err(Error::Extra)
        } else {
            Ok(())
        }
    }

    /// Goes to the start of the next byte, unless this is one. All bits up to there have to be `filler`.
    pub(crate) fn align(&mut self, filler: bool, name: &'static str) -> Result<(), Error> {
        while !self.at.is_multiple_of(8) {
            if self.flag()? != filler {
                return Err(Error::Value(name));
            }
        }
        Ok(())
    }

    /// Such a number, which may be `most` at the largest.
    pub(crate) fn number_to(&mut self, most: u32, name: &'static str) -> Result<u32, Error> {
        let number = self.number(name)?;
        if number > most {
            Err(Error::Value(name))
        } else {
            Ok(number)
        }
    }

    /// Such a number, which may be `most` at the largest.
    pub(crate) fn small(&mut self, most: u8, name: &'static str) -> Result<u8, Error> {
        let number = self.number_to(most.into(), name)?;
        Ok(number.to_le_bytes()[0])
    }

    /// An Exp-Golomb code for a number that can be negative (section 9.1.1): `se(v)`.
    pub(crate) fn signed(&mut self, name: &'static str) -> Result<i32, Error> {
        let number = self.number(name)?;
        // 1, -1, 2, -2 and so on. The largest number is even, so no half is over 2^31 - 1.
        let half = number.div_ceil(2).cast_signed();
        Ok(if number.bitand(1) == 1 { half } else { -half })
    }

    /// Such a number from `least` to `most`.
    pub(crate) fn signed_in(
        &mut self,
        least: i8,
        most: i8,
        name: &'static str,
    ) -> Result<i8, Error> {
        let number = i8::try_from(self.signed(name)?).map_err(|_| Error::Value(name))?;
        if (least..=most).contains(&number) {
            Ok(number)
        } else {
            Err(Error::Value(name))
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::Bits;
    use crate::Error;

    #[test]
    fn numbers_are_read_as_table_9_2_says() {
        // 1 010 011 00100 00101 00110 00111 0001000 and the bit that ends it.
        let bytes = [
            0b1010_0110,
            0b0100_0010,
            0b1001_1000,
            0b1110_0010,
            0b0010_0000,
        ];
        let mut bits = Bits::new(&bytes).unwrap();
        for number in 0..8 {
            assert_eq!(bits.number("number"), Ok(number));
        }
        assert!(!bits.is_more());
        assert_eq!(bits.number("number"), Err(Error::Short));

        let mut bits = Bits::new(&bytes).unwrap();
        for number in [0, 1, -1, 2, -2, 3, -3, 4] {
            assert_eq!(bits.signed("number"), Ok(number));
        }
    }

    #[test]
    fn the_longest_codes_hold_what_32_bits_can() {
        // 31 zeros, 32 ones: 2^32 - 2. The last bit is the end.
        let bytes = [0, 0, 0, 1, 255, 255, 255, 255];
        assert_eq!(
            Bits::new(&bytes).unwrap().number("number"),
            Ok(u32::MAX - 1)
        );
        assert_eq!(Bits::new(&bytes).unwrap().signed("number"), Ok(-i32::MAX));

        // One zero more.
        let bytes = [0, 0, 0, 0, 255, 255, 255, 255, 255];
        let number = Bits::new(&bytes).unwrap().number("number");
        assert_eq!(number, Err(Error::Value("number")));

        // Zeros up to the end.
        let bytes = [0, 0, 1];
        let number = Bits::new(&bytes).unwrap().number("number");
        assert_eq!(number, Err(Error::Short));
    }

    #[test]
    fn nothing_is_read_past_the_end() {
        let mut bits = Bits::new(&[0b1010_1000, 0, 0]).unwrap();
        assert_eq!(bits.take(4), Ok(0b1010));
        assert_eq!(bits.finish(), Ok(()));
        assert_eq!(bits.take(1), Err(Error::Short));

        let mut bits = Bits::new(&[0x12, 0x34, 0x56, 0x78, 0x9A, 0x80]).unwrap();
        assert_eq!(bits.take(4), Ok(1));
        assert_eq!(bits.finish(), Err(Error::Extra));
        assert_eq!(bits.take(32), Ok(0x2345_6789));
        assert_eq!(bits.byte(4), Ok(0xA));
        assert_eq!(bits.finish(), Ok(()));

        assert!(Bits::new(&[]).is_err());
        assert!(Bits::new(&[0, 0]).is_err());
    }

    #[test]
    fn a_payload_whose_bits_may_not_be_countable_is_refused() {
        let zeros = vec![0; Bits::MOST];
        let error = Bits::new(&zeros).err();
        assert_eq!(error, Some(Error::Long(1 << 28)));
    }
}
