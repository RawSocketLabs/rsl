//! Reads bits, the lowest of each byte first.

use core::ops::{BitAnd, BitAndAssign, BitOrAssign, Shl, Shr, ShrAssign};

/// A piece of the stream.
#[derive(Debug)]
pub(super) struct Input<'a> {
    /// All of it.
    pub(super) bytes: &'a [u8],

    /// How many of `bytes` were taken.
    pub(super) at: usize,
}

impl<'a> Input<'a> {
    /// The bytes that were not taken yet.
    #[inline]
    pub(super) fn rest(&self) -> &'a [u8] {
        self.bytes.get(self.at..).unwrap_or_default()
    }
}

/// Bits that were taken from the input and not used yet.
#[derive(Clone, Copy, Debug)]
pub(super) struct Bits {
    /// The next bits, from the lowest one on. Those after the first `held` are either 0 or what the input has there.
    cache: u64,

    /// How many bits of `cache` can be used: at most 63.
    held: u32,
}

impl Bits {
    /// None yet.
    pub(super) const fn new() -> Self {
        Self { cache: 0, held: 0 }
    }

    /// Takes bytes from `input` until at least 56 bits are held, or none are left.
    #[inline]
    pub(super) fn fill(&mut self, input: &mut Input<'_>) {
        if let Some(word) = input.rest().first_chunk::<8>() {
            self.cache
                .bitor_assign(u64::from_le_bytes(*word).shl(self.held));
            // As many whole bytes as there was room for.
            let taken = (63 - self.held).shr(3_u32);
            input.at += taken as usize;
            self.held += taken.shl(3_u32);
        } else {
            while self.held < 56 {
                let Some(&byte) = input.rest().first() else {
                    break;
                };
                self.cache.bitor_assign(u64::from(byte).shl(self.held));
                self.held += 8;
                input.at += 1;
            }
        }
    }

    /// The next bits, from the lowest one on. Those after the first [`Bits::held`] mean nothing.
    #[inline]
    pub(super) const fn peek(self) -> u64 {
        self.cache
    }

    /// How many bits there are.
    #[inline]
    pub(super) const fn held(self) -> u32 {
        self.held
    }

    /// Goes past `count` bits. `None` if there are fewer.
    #[inline]
    pub(super) fn skip(&mut self, count: u32) -> Option<()> {
        self.held = self.held.checked_sub(count)?;
        self.cache.shr_assign(count);
        Some(())
    }

    /// The next `count` bits, of which there are at most 32. `None` if there are fewer.
    #[inline]
    pub(super) fn take(&mut self, count: u32) -> Option<u32> {
        let value = self.cache.bitand(1_u64.shl(count) - 1);
        self.skip(count)?;
        u32::try_from(value).ok()
    }

    /// Goes to the next byte.
    pub(super) fn align(&mut self) {
        let _ = self.skip(self.held % 8);
    }

    /// Gives back the whole bytes that are held. They have to be from `input`, not from one before it.
    pub(super) fn give_back(&mut self, input: &mut Input<'_>) {
        input.at -= (self.held / 8) as usize;
        self.held %= 8;
        self.trim();
    }

    /// Forgets the bits after those that are held, as others may come there.
    #[inline]
    pub(super) fn trim(&mut self) {
        self.cache.bitand_assign(1_u64.shl(self.held) - 1);
    }
}
