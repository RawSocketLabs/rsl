//! Reads the data of an image bit by bit.

use core::ops::{BitAnd, BitOr, BitOrAssign, Not, Shl, ShlAssign, Shr};

use super::codes::Codes;
use crate::tables::PLACES;

/// How many bits there are for sure after [`Bits::fill`]. A code has at most 16, and up to 15 come after it.
const ENOUGH: u32 = 32;

/// The largest numbers have this many bits (tables F.1 and F.2).
const LARGEST: u8 = 11;

/// The bits up to the next marker. After those come zeros.
#[derive(Clone, Debug)]
pub(super) struct Bits<'a> {
    /// What follows the bits that are held.
    rest: &'a [u8],

    /// The next bits, from the highest one on. Those after them are 0.
    held: u64,

    /// How many are held.
    count: u32,

    /// How many of those that are or were held came after the end. They are the last ones.
    added: u32,
}

/// The data doesn't stand for a block, so it is damaged.
#[derive(Clone, Copy, Debug)]
pub(super) struct Damaged;

impl<'a> Bits<'a> {
    pub(super) const fn new(data: &'a [u8]) -> Self {
        Self {
            rest: data,
            held: 0,
            count: 0,
            added: 0,
        }
    }

    /// What follows the bits that are held, and how many whole bytes of those were not read. Only if all bytes before a
    /// marker are held, that is where the marker is.
    pub(super) const fn end(&self) -> (&'a [u8], usize) {
        let unread = self.count.saturating_sub(self.added) / 8;
        (self.rest, unread as usize)
    }

    /// Reads the numbers of a block into `block`, which is all zeros, and in which each has the place that it has in the
    /// image. They are multiplied with their steps, which are in the order of the file. `last` is the first number of
    /// the block before, without that. This returns whether there is any other than the first (section F.2.2).
    pub(super) fn block(
        &mut self,
        [first, others]: [&Codes; 2],
        steps: &[u16; 64],
        last: &mut i32,
        block: &mut [i16; 64],
    ) -> Result<bool, Damaged> {
        self.fill();
        let size = self.value(first)?;
        *last = last.wrapping_add(self.number(size)?);
        block[0] = scaled(*last, steps[0]);

        let mut place = 1;
        let mut is_flat = true;
        while place < 64 {
            self.fill();
            let value = self.value(others)?;
            let (zeros, size) = (value.shr(4_u32), value.bitand(0x0F));
            place += usize::from(zeros);
            if size == 0 {
                match zeros {
                    0 => break,
                    15 => place += 1,
                    _ => return Err(Damaged),
                }
                continue;
            }
            let number = self.number(size)?;
            let (Some(&to), Some(&step)) = (PLACES.get(place), steps.get(place)) else {
                return Err(Damaged);
            };
            block[usize::from(to).bitand(63)] = scaled(number, step);
            is_flat = false;
            place += 1;
        }
        // Its zeros go on into the next block.
        if place > 64 {
            return Err(Damaged);
        }
        self.check()?;
        Ok(!is_flat)
    }

    /// Whether all that was read so far came before the end.
    #[inline]
    pub(super) const fn check(&self) -> Result<(), Damaged> {
        if self.added > self.count {
            Err(Damaged)
        } else {
            Ok(())
        }
    }

    /// Makes sure that [`ENOUGH`] bits are held.
    #[inline]
    pub(super) fn fill(&mut self) {
        if self.count >= ENOUGH {
            return;
        }
        if let Some((&next, rest)) = self.rest.split_first_chunk::<4>() {
            let next = u32::from_be_bytes(next);
            // A byte of `inverse` is 0 if that of `next` is 0xFF. Only then, or in a byte before one, this has a high bit.
            let inverse = next.not();
            let is_plain = inverse
                .wrapping_sub(0x0101_0101)
                .bitand(next)
                .bitand(0x8080_8080)
                == 0;
            if is_plain {
                self.held.bitor_assign(u64::from(next).shl(32 - self.count));
                self.count += 32;
                self.rest = rest;
                return;
            }
        }
        self.fill_slowly();
    }

    /// The same byte by byte.
    #[cold]
    fn fill_slowly(&mut self) {
        while self.count <= 56 {
            let (byte, size) = match self.rest {
                // The 0 only says that this is no marker (section B.1.1.5).
                [0xFF, 0, ..] => (0xFF, 2),
                [0xFF, ..] | [] => (0, 0),
                [byte, ..] => (*byte, 1),
            };
            self.rest = &self.rest[size..];
            if size == 0 {
                self.added += 8;
            }
            self.held.bitor_assign(u64::from(byte).shl(56 - self.count));
            self.count += 8;
        }
    }

    /// Takes this many bits away. There have to be as many, and fewer than 64.
    #[inline]
    fn skip(&mut self, size: u32) {
        self.held.shl_assign(size);
        self.count = self.count.wrapping_sub(size);
    }

    /// The value of the next code.
    #[inline]
    pub(super) fn value(&mut self, codes: &Codes) -> Result<u8, Damaged> {
        let (value, size) = codes.find(self.held).ok_or(Damaged)?;
        self.skip(size);
        Ok(value)
    }

    /// The next bit.
    #[inline]
    pub(super) fn bit(&mut self) -> bool {
        let is_set = self.held.cast_signed() < 0;
        self.skip(1);
        is_set
    }

    /// How many blocks in a row have no more numbers, which has this many bits after the first one (table G.1). There
    /// are at most 14.
    #[inline]
    pub(super) fn run(&mut self, size: u8) -> u32 {
        // The highest bit is the one that is not written.
        let [high @ .., _, _, _, _] = self
            .held
            .shr(1_u32)
            .bitor(1_u64.shl(63_u32))
            .shr(31 - u32::from(size.min(31)))
            .to_be_bytes();
        self.skip(size.into());
        u32::from_be_bytes(high)
    }

    /// The next number, which has this many bits. Where the first one is 0, it is negative (figure F.12).
    #[inline]
    pub(super) fn number(&mut self, size: u8) -> Result<i32, Damaged> {
        if size > LARGEST {
            return Err(Damaged);
        }
        if size == 0 {
            return Ok(0);
        }
        // All ones if the first bit is 0.
        let below = self.held.cast_signed().shr(63_u32).not();
        let [_, _, _, _, high @ ..] = self.held.shr(64 - u32::from(size)).to_be_bytes();
        let least = 1_i32.shl(size) - 1;
        self.skip(size.into());
        let below = if below == 0 { 0 } else { least };
        Ok(i32::from_be_bytes(high) - below)
    }
}

/// A number times its step. Only in damaged or made-up data is it too large.
#[inline]
pub(super) fn scaled(number: i32, step: u16) -> i16 {
    let number = number.saturating_mul(step.into());
    let [.., high, low] = number.clamp(i16::MIN.into(), i16::MAX.into()).to_be_bytes();
    i16::from_be_bytes([high, low])
}
