//! The payload of a unit before and after emulation prevention.

use alloc::vec::Vec;
use core::ops::{BitAnd, BitOr, Shl, Shr};

/// A mark to go back to when a macroblock needs a coarser scale.
#[derive(Clone, Copy, Default)]
pub(super) struct Mark {
    /// The low bits that have not filled a word yet. Higher bits count for nothing.
    cache: u64,

    /// Bits written, including those in the cache.
    pub(super) bits: usize,
}

/// The bits written so far, the highest first. Reserve room before each macroblock.
#[derive(Default)]
pub(super) struct Output {
    /// Whole words, then whole bytes once finished.
    bytes: Vec<u8>,

    mark: Mark,
}

impl Output {
    pub(super) fn clear(&mut self) {
        self.bytes.clear();
        self.mark = Mark::default();
    }

    pub(super) fn reserve(
        &mut self,
        bytes: usize,
    ) -> Result<(), alloc::collections::TryReserveError> {
        self.bytes.try_reserve(bytes)
    }

    pub(super) const fn mark(&self) -> Mark {
        self.mark
    }

    pub(super) fn rewind(&mut self, mark: Mark) {
        self.bytes.truncate(mark.bits / 32 * 4);
        self.mark = mark;
    }

    /// A number that fits in `width` bits, at most 32.
    #[inline]
    pub(super) fn put(&mut self, value: u32, width: u32) {
        debug_assert!(width <= 32 && u64::from(value) < 1_u64.shl(width));
        let cache = self.mark.cache.shl(width).bitor(u64::from(value));
        let held = self.mark.bits.bitand(31);
        self.mark.cache = cache;
        self.mark.bits += width as usize;
        if held + width as usize >= 32 {
            let [_, _, _, _, word @ ..] = cache.shr(self.mark.bits.bitand(31)).to_be_bytes();
            self.bytes.extend_from_slice(&word);
        }
    }

    pub(super) fn flag(&mut self, value: bool) {
        self.put(u32::from(value), 1);
    }

    /// Unsigned Exp-Golomb, for the small numbers of the headers and macroblocks.
    pub(super) fn ue(&mut self, value: u32) {
        let n = value + 1;
        let zeros = n.ilog2();
        if zeros >= 16 {
            self.put(0, zeros);
            self.put(n, zeros + 1);
        } else {
            self.put(n, 2 * zeros + 1);
        }
    }

    /// Signed Exp-Golomb, zero followed by 1, -1, 2, -2 and so on.
    pub(super) fn se(&mut self, value: i32) {
        self.ue(2 * value.unsigned_abs() - u32::from(value > 0));
    }

    /// End the payload at a byte boundary with a one and as many zeros as needed.
    pub(super) fn finish(&mut self) {
        self.flag(true);
        let held = self.mark.bits.bitand(31);
        let word = self.mark.cache.shl(32 - held).to_be_bytes();
        self.bytes.extend_from_slice(&word[4..][..held.div_ceil(8)]);
    }

    /// Most bytes needed for the unit including its header, even if the payload is all zeros.
    pub(super) fn most(&self) -> usize {
        1 + self.bytes.len() + self.bytes.len() / 2
    }

    /// Append one unit without a size or a start code (section 7.3.1).
    pub(super) fn append(&self, header: u8, to: &mut Vec<u8>) {
        to.push(header);
        self.escaped(|byte| to.push(byte));
    }

    /// Replace one sample only after reserving room for it, including all escapes.
    pub(super) fn sample(
        &self,
        header: u8,
        sample: &mut Vec<u8>,
    ) -> Result<(), alloc::collections::TryReserveError> {
        let most = 4 + self.most();
        sample.try_reserve(most.saturating_sub(sample.len()))?;
        sample.clear();
        sample.extend([0; 4]);
        self.append(header, sample);
        let size = u32::try_from(sample.len() - 4).expect("bounded by level 6.2");
        sample[..4].copy_from_slice(&size.to_be_bytes());
        Ok(())
    }

    /// Count the actual escapes when the worst case would not fit.
    pub(super) fn size(&self) -> usize {
        let mut size = 1;
        self.escaped(|_| size += 1);
        size
    }

    fn escaped(&self, mut put: impl FnMut(u8)) {
        let mut zeros = 0;
        for &byte in &self.bytes {
            if zeros == 2 && byte <= 3 {
                put(3);
                zeros = 0;
            }
            put(byte);
            zeros = if byte == 0 { zeros + 1 } else { 0 };
        }
    }

    #[cfg(test)]
    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_abandoned_macroblock_cannot_change_the_bits_before_it() {
        for first in 0..=63 {
            let mut bits = Output::default();
            for _ in 0..first {
                bits.flag(true);
            }
            let mark = bits.mark();
            for _ in 0..4 {
                bits.put(0, 32);
            }
            bits.rewind(mark);
            for _ in first..63 {
                bits.flag(true);
            }
            bits.finish();
            assert_eq!(bits.bytes(), &[255; 8]);
        }
    }

    #[test]
    fn a_zero_after_an_escape_starts_the_next_run() {
        let mut bits = Output::default();
        bits.put(0, 32);
        bits.put(1, 8);
        bits.put(0, 16);
        bits.put(3, 8);
        bits.finish();
        let mut unit = Vec::new();
        bits.append(0x65, &mut unit);
        assert_eq!(unit, [0x65, 0, 0, 3, 0, 0, 3, 1, 0, 0, 3, 3, 128]);
    }
}
