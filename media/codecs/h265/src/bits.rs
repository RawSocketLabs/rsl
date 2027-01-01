//! Header fields within a raw byte sequence payload (sections 7 and 9.2).

use crate::Error;

/// A position in a prefix or a complete payload. A complete payload excludes its final stop bit.
pub(crate) struct Bits<'a> {
    /// Unescaped bytes of a parameter set or slice segment.
    bytes: &'a [u8],

    /// Number of bits already read.
    at: usize,

    /// Position of `rbsp_stop_one_bit`, or the end of a prefix.
    end: usize,
}

impl<'a> Bits<'a> {
    /// All bits in the first four bytes, without requiring a stop bit.
    pub(crate) fn prefix(bytes: &'a [u8]) -> Self {
        let bytes = &bytes[..bytes.len().min(4)];
        Self {
            bytes,
            at: 0,
            end: bytes.len() * 8,
        }
    }

    /// Parameter sets end at the byte that contains the stop bit. Only slices
    /// can have CABAC zero words after it.
    pub(crate) fn new(bytes: &'a [u8]) -> Result<Self, Error> {
        let &last = bytes.last().ok_or(Error::Short)?;
        if last == 0 {
            return Err(Error::Value("rbsp_trailing_bits"));
        }
        let total = bytes.len().checked_mul(8).ok_or(Error::Long(bytes.len()))?;
        let end = total - 1 - last.trailing_zeros() as usize;
        Ok(Self { bytes, at: 0, end })
    }

    /// A slice can end in any number of two-byte CABAC zero words.
    pub(crate) fn segment(bytes: &'a [u8]) -> Result<Self, Error> {
        let end = bytes.iter().rposition(|&b| b != 0).ok_or(Error::Short)? + 1;
        if !(bytes.len() - end).is_multiple_of(2) {
            return Err(Error::Value("cabac_zero_word"));
        }
        Self::new(&bytes[..end])
    }

    /// A fixed-width index in a set, inferred as zero for a singleton.
    pub(crate) fn index(&mut self, count: u32, field: &'static str) -> Result<u32, Error> {
        let last = count.checked_sub(1).ok_or(Error::Value(field))?;
        if last == 0 {
            return Ok(0);
        }
        let index = self.take(last.bit_width())?;
        if index > last {
            return Err(Error::Value(field));
        }
        Ok(index)
    }

    /// A small fixed-width index in a list.
    pub(crate) fn choice(&mut self, count: usize, field: &'static str) -> Result<u8, Error> {
        let n = u32::try_from(count).map_err(|_| Error::Limit(field))?;
        u8::try_from(self.index(n, field)?).map_err(|_| Error::Limit(field))
    }

    /// Consume `byte_alignment()`, including the leading one even when
    /// already aligned. Return the byte position immediately after it.
    pub(crate) fn align(&mut self) -> Result<usize, Error> {
        let width = 8 - u32::from(self.at.to_le_bytes()[0] % 8);
        if self.take(width)? != 1 << (width - 1) {
            return Err(Error::Value("byte_alignment"));
        }
        Ok(self.at / 8)
    }

    pub(crate) const fn remaining(&self) -> usize {
        self.end - self.at
    }

    pub(crate) fn finish(&self) -> Result<(), Error> {
        if self.at == self.end {
            Ok(())
        } else {
            Err(Error::Extra)
        }
    }

    pub(crate) fn skip(&mut self, count: u32) -> Result<(), Error> {
        if count as usize > self.end - self.at {
            return Err(Error::Short);
        }
        self.at += count as usize;
        Ok(())
    }

    /// Up to 57 bits are visible even if the first one ends a byte. The
    /// lookahead can include the stop bit, but [`Self::skip`] cannot.
    fn ahead(&self) -> u64 {
        let rest = &self.bytes[self.at / 8..];
        let word = rest.first_chunk::<8>().copied().unwrap_or_else(|| {
            let mut padded = [0; 8];
            padded[..rest.len()].copy_from_slice(rest);
            padded
        });
        u64::from_be_bytes(word) << (self.at % 8)
    }

    /// A fixed-width unsigned integer, most significant bit first.
    pub(crate) fn take(&mut self, count: u32) -> Result<u32, Error> {
        debug_assert!((1..=32).contains(&count));
        let word = self.ahead();
        self.skip(count)?;
        Ok(u32::try_from(word >> (64 - count)).unwrap_or(u32::MAX))
    }

    pub(crate) fn word(&mut self, count: u32) -> Result<u16, Error> {
        debug_assert!(count <= 16);
        u16::try_from(self.take(count)?).map_err(|_| Error::Value("word"))
    }

    pub(crate) fn byte(&mut self, count: u32) -> Result<u8, Error> {
        debug_assert!(count <= 8);
        Ok(self.take(count)?.to_le_bytes()[0])
    }

    pub(crate) fn flag(&mut self) -> Result<bool, Error> {
        Ok(self.take(1)? != 0)
    }

    /// A whole number of bytes at a byte boundary.
    pub(crate) fn aligned<const N: usize>(&mut self) -> Result<&'a [u8; N], Error> {
        debug_assert!(self.at.is_multiple_of(8));
        let start = self.at / 8;
        self.skip(u32::try_from(N * 8).map_err(|_| Error::Short)?)?;
        self.bytes[start..].first_chunk().ok_or(Error::Short)
    }

    /// Unsigned Exp-Golomb. With at most 31 leading zeros the largest value
    /// is 2^32 − 2, so a field stored as one less can safely be incremented.
    pub(crate) fn ue(&mut self) -> Result<u32, Error> {
        let zeros = self.ahead().leading_zeros();
        if zeros > 31 {
            return Err(Error::Value("Exp-Golomb code"));
        }
        self.skip(zeros)?;
        Ok(self.take(zeros + 1)? - 1)
    }

    /// Signed Exp-Golomb alternates positive and negative values after zero.
    pub(crate) fn se(&mut self) -> Result<i32, Error> {
        let code = self.ue()?;
        let magnitude = i32::try_from(code.div_ceil(2)).map_err(|_| Error::Value("se(v)"))?;
        Ok(if code % 2 == 0 { -magnitude } else { magnitude })
    }

    /// A signed Exp-Golomb value in a small inclusive interval.
    pub(crate) fn signed(&mut self, min: i8, max: i8, name: &'static str) -> Result<i8, Error> {
        let value = i8::try_from(self.se()?).map_err(|_| Error::Value(name))?;
        if !(min..=max).contains(&value) {
            return Err(Error::Value(name));
        }
        Ok(value)
    }

    /// An unsigned Exp-Golomb field bounded to a small range.
    pub(crate) fn small(&mut self, max: u8, name: &'static str) -> Result<u8, Error> {
        Ok(self.limited(u32::from(max), name)?.to_le_bytes()[0])
    }

    /// Check a count before using it for a loop, index or allocation.
    pub(crate) fn limited(&mut self, max: u32, name: &'static str) -> Result<u32, Error> {
        let n = self.ue()?;
        if n > max {
            Err(Error::Value(name))
        } else {
            Ok(n)
        }
    }
}
