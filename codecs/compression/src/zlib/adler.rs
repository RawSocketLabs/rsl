//! The checksum of RFC 1950, section 2.2.

use core::ops::{BitOr, Shl};

/// What both sums are taken modulo.
const MODULUS: u32 = 65_521;

/// How many bytes can be added before a sum has to be reduced, or it could get longer than 32 bits.
const MOST: usize = 5552;

/// The checksum of the bytes so far.
#[derive(Clone, Copy, Debug)]
pub(super) struct Adler {
    /// One plus the sum of the bytes.
    sum: u32,

    /// The sum of what `sum` was after each byte.
    sums: u32,
}

impl Default for Adler {
    fn default() -> Self {
        Self::new()
    }
}

impl Adler {
    /// That of no bytes.
    pub(super) const fn new() -> Self {
        Self { sum: 1, sums: 0 }
    }

    /// Adds bytes.
    pub(super) fn add(&mut self, bytes: &[u8]) {
        for part in bytes.chunks(MOST) {
            for &byte in part {
                self.sum += u32::from(byte);
                self.sums += self.sum;
            }
            self.sum %= MODULUS;
            self.sums %= MODULUS;
        }
    }

    /// The number that ends a stream.
    pub(super) fn value(self) -> u32 {
        self.sums.shl(16_u32).bitor(self.sum)
    }
}
