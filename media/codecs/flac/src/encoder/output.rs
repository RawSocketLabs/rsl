//! Writes numbers of any number of bits, the highest bit first.

use alloc::vec::Vec;
use core::ops::{BitAnd, BitOr, Shl, Shr};

/// The end of `bytes`, which may be between two bits.
pub(crate) struct Output<'a> {
    bytes: &'a mut Vec<u8>,

    /// The bits that are not in `bytes` yet, in the lowest places. Those above them are old and count for nothing.
    cache: u64,

    /// How many those are, always fewer than 32.
    held: u32,
}

impl<'a> Output<'a> {
    pub(crate) const fn new(bytes: &'a mut Vec<u8>) -> Self {
        Self {
            bytes,
            cache: 0,
            held: 0,
        }
    }

    /// Appends the lowest `count` bits of `value`, of which there are at most 32. All others have to be 0.
    #[inline]
    pub(crate) fn put(&mut self, value: u64, count: u32) {
        self.cache = self.cache.shl(count).bitor(value);
        self.held += count;
        if self.held >= 32 {
            self.held -= 32;
            let [_, _, _, _, word @ ..] = self.cache.shr(self.held).to_be_bytes();
            self.bytes.extend_from_slice(&word);
        }
    }

    /// Appends a number that may be negative in `count` bits, of which there are at most 33.
    #[inline]
    pub(crate) fn put_signed(&mut self, value: i64, count: u32) {
        let value = value.cast_unsigned();
        if count > 32 {
            self.put(value.shr(32_u32).bitand(1), count - 32);
        }
        let count = count.min(32);
        self.put(value.bitand(u64::MAX.shr(64 - count)), count);
    }

    /// Appends this many zeros and a one.
    pub(crate) fn put_zeros(&mut self, mut zeros: u32) {
        while zeros >= 32 {
            self.put(0, 32);
            zeros -= 32;
        }
        self.put(1, zeros + 1);
    }

    /// Appends a Rice code (section 9.2.7.2) with `low` bits after the one, of which there are at most 30.
    #[inline]
    pub(crate) fn put_rice(&mut self, folded: u32, low: u32) {
        let zeros = folded.shr(low);
        let one = 1_u64.shl(low);
        let rest = u64::from(folded).bitand(one - 1);
        if zeros < 32 - low {
            self.put(one.bitor(rest), zeros + 1 + low);
        } else {
            self.put_zeros(zeros);
            self.put(rest, low);
        }
    }

    /// Fills the last byte with zeros.
    pub(crate) fn finish(mut self) {
        self.put(0, self.held.wrapping_neg().bitand(7));
        let left = self.cache.shl(32 - self.held).to_be_bytes();
        self.bytes
            .extend_from_slice(&left[4..][..self.held.shr(3_u32) as usize]);
    }
}
