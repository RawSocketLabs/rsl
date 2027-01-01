//! Writes bits, the lowest of each byte first.

use alloc::vec::Vec;
use core::ops::{BitOrAssign, Shl, ShrAssign};

/// Bits that do not fill a byte yet, or that were not worth writing alone.
#[derive(Clone, Copy, Debug)]
pub(super) struct Writer {
    /// The bits, from the lowest one on, and 0 after them.
    cache: u64,

    /// How many there are: at most 31 between two calls.
    held: u32,
}

impl Writer {
    /// None yet.
    pub(super) const fn new() -> Self {
        Self { cache: 0, held: 0 }
    }

    /// Writes the lowest `count` bits of `value`, which has no others. There can be 32 at most.
    #[inline]
    pub(super) fn put(&mut self, value: u32, count: u32, output: &mut Vec<u8>) {
        self.cache.bitor_assign(u64::from(value).shl(self.held));
        self.held += count;
        if self.held >= 32 {
            let [a, b, c, d, ..] = self.cache.to_le_bytes();
            output.extend_from_slice(&[a, b, c, d]);
            self.cache.shr_assign(32_u32);
            self.held -= 32;
        }
    }

    /// Goes to the next byte, and writes all before it.
    pub(super) fn align(&mut self, output: &mut Vec<u8>) {
        let count = self.held.div_ceil(8) as usize;
        output.extend_from_slice(&self.cache.to_le_bytes()[..count]);
        *self = Self::new();
    }

    /// How many bits there are in the output and here.
    pub(super) const fn written(self, output: &[u8]) -> usize {
        8 * output.len() + self.held as usize
    }

    /// How many bits are missing until the next byte, once `count` more are written.
    pub(super) const fn until_byte(self, count: u32) -> u32 {
        (self.held + count).wrapping_neg() % 8
    }
}
