//! Reads numbers of any number of bits, the highest bit first.

use core::ops::{BitAnd, BitOr, BitOrAssign, Neg, Shl, ShlAssign, Shr};

use crate::ErrorKind;

/// A place between two bits of `bytes`.
pub(crate) struct Bits<'a> {
    bytes: &'a [u8],

    /// The first byte that is not counted in `held`.
    next: usize,

    /// The next bits, from the highest one on. Those after the first `held` are either 0 or what `bytes` has there.
    cache: u64,

    /// How many bits of `cache` can be used.
    held: u32,
}

impl<'a> Bits<'a> {
    pub(crate) const fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            next: 0,
            cache: 0,
            held: 0,
        }
    }

    /// Makes at least 56 bits usable, or all that are left.
    #[inline]
    fn fill(&mut self) {
        let left = self.bytes.get(self.next..).unwrap_or_default();
        if let Some((word, _)) = left.split_first_chunk::<8>() {
            self.cache
                .bitor_assign(u64::from_be_bytes(*word).shr(self.held));
            // As many whole bytes as there was room for.
            let taken = (63 - self.held).shr(3_u32);
            self.next += taken as usize;
            self.held += taken.shl(3_u32);
        } else {
            for &byte in left {
                if self.held > 56 {
                    break;
                }
                self.cache.bitor_assign(u64::from(byte).shl(56 - self.held));
                self.next += 1;
                self.held += 8;
            }
        }
    }

    /// The next `count` bits, of which there are at most 56.
    #[inline]
    pub(crate) fn take(&mut self, count: u32) -> Result<u64, ErrorKind> {
        if self.held < count {
            self.fill();
            if self.held < count {
                return Err(ErrorKind::Short);
            }
        }
        // In two steps, because a shift by 64 is none.
        let value = self.cache.shr(1_u32).shr(63 - count);
        self.skip(count);
        Ok(value)
    }

    /// Goes past `count` bits that are held, and fewer than 64.
    #[inline]
    fn skip(&mut self, count: u32) {
        self.cache.shl_assign(count);
        self.held -= count;
    }

    #[inline]
    pub(crate) fn flag(&mut self) -> Result<bool, ErrorKind> {
        Ok(self.take(1)? == 1)
    }

    /// A number of `count` bits that can be negative.
    #[inline]
    pub(crate) fn signed(&mut self, count: u32) -> Result<i64, ErrorKind> {
        let value = self.take(count)?;
        let unused = 64 - count;
        Ok(value
            .checked_shl(unused)
            .unwrap_or_default()
            .cast_signed()
            .checked_shr(unused)
            .unwrap_or_default())
    }

    /// How many zeros come before the next one, which is gone past too. Not looked for any further after `most`.
    pub(crate) fn zeros(&mut self, most: u32) -> Result<Option<u32>, ErrorKind> {
        // Zeros can go on for longer than 32 bits can count.
        let mut count = 0_u64;
        loop {
            self.fill();
            let zeros = self.cache.leading_zeros();
            if zeros < self.held {
                self.skip(zeros);
                self.skip(1);
                count += u64::from(zeros);
                let count = u32::try_from(count).ok();
                return Ok(count.filter(|&count| count <= most));
            }
            if self.held == 0 {
                return Err(ErrorKind::Short);
            }
            count += u64::from(self.held);
            if count > u64::from(most) {
                return Ok(None);
            }
            // The bits after those that are held are read again.
            (self.cache, self.held) = (0, 0);
        }
    }

    /// A Rice code (section 9.2.7.2) with `low` bits after the one: the number before its sign is put back.
    /// Anything too large is `u32::MAX`, which no residual can be.
    #[inline]
    pub(crate) fn rice(&mut self, low: u32) -> Result<u32, ErrorKind> {
        if self.held < 32 {
            self.fill();
        }
        let zeros = self.cache.leading_zeros();
        let size = zeros + 1 + low;
        let folded = if size <= self.held {
            let rest = self.cache.shl(zeros).shl(1_u32);
            let part = rest.shr(1_u32).shr(63 - low);
            self.cache = rest.shl(low);
            self.held -= size;
            u64::from(zeros).shl(low).bitor(part)
        } else {
            let most = u32::MAX.shr(low);
            let Some(zeros) = self.zeros(most)? else {
                return Ok(u32::MAX);
            };
            u64::from(zeros).shl(low).bitor(self.take(low)?)
        };
        Ok(u32::try_from(folded).unwrap_or(u32::MAX))
    }

    /// Goes to the start of the next byte, unless this is one, and gives where that is. `None` if a bit before it is
    /// not zero.
    pub(crate) fn align(&mut self) -> Result<Option<usize>, ErrorKind> {
        let padding = self.take(self.held.bitand(7))?;
        let at = self.next - self.held.shr(3_u32) as usize;
        Ok((padding == 0).then_some(at))
    }

    /// The number that a Rice code stands for: 0, -1, 1, -2, 2 and so on.
    #[inline]
    pub(crate) fn unfold(folded: u32) -> i32 {
        let sign = folded.bitand(1).cast_signed().neg();
        core::ops::BitXor::bitxor(folded.shr(1_u32).cast_signed(), sign)
    }
}
