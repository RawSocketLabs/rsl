//! Range-coded symbols from the front and raw bits from the back (RFC 6716 section 5.1).

use super::{LEAST, bit_length, eighths};

/// The two streams share the last partially written byte. The caller
/// supplies the frame size before any allocation decision is made.
pub(crate) struct RangeEncoder<'a> {
    /// The frame, without the packet header.
    bytes: &'a mut [u8],

    /// Whole bytes emitted by normalization.
    next: usize,

    /// Bits already placed at the other end.
    taken: usize,

    /// Low end of the interval, including a possible carry into the last byte.
    low: u32,

    /// Number of codes in the interval, identical in the decoder.
    size: u32,
}

impl<'a> RangeEncoder<'a> {
    pub(crate) fn new(bytes: &'a mut [u8]) -> Self {
        bytes.fill(0);
        Self {
            bytes,
            next: 0,
            taken: 0,
            low: 0,
            size: 1 << 31,
        }
    }

    pub(crate) fn len(&self) -> i32 {
        i32::try_from(self.bytes.len() * 8).unwrap_or(i32::MAX)
    }

    /// The decoder starts with 32 bits in hand and a leading bit in reserve.
    fn total(&self) -> i32 {
        33 + i32::try_from(8 * self.next + self.taken).unwrap_or(i32::MAX - 33)
    }

    pub(crate) fn used(&self) -> i32 {
        self.total() - bit_length(self.size)
    }

    pub(crate) fn used_eighths(&self) -> i32 {
        eighths(self.total(), self.size)
    }

    pub(crate) fn has(&self, bits: i32) -> bool {
        self.used() + bits <= self.len()
    }

    /// The subinterval for a symbol whose cumulative frequencies are
    /// `start` up to, but excluding, `end`. The first gets the remainder
    /// of the division (section 5.1.1, verified erratum 4853).
    pub(crate) fn put(&mut self, start: u32, end: u32, parts: u32) {
        debug_assert!(start < end && end <= parts && parts <= 65536);
        let step = self.size / parts;
        if start == 0 {
            self.size -= step * (parts - end);
        } else {
            self.low += self.size - step * (parts - start);
            self.size = step * (end - start);
        }
        while self.size <= LEAST {
            self.emit(self.low >> 23);
            self.low = (self.low << 8) & 0x7FFF_FFFF;
            self.size <<= 8;
        }
    }

    pub(crate) fn bit(&mut self, set: bool, rarity: u32) {
        let parts = 1 << rarity;
        if set {
            self.put(parts - 1, parts, parts);
        } else {
            self.put(0, parts - 1, parts);
        }
    }

    /// Inverse cumulative frequencies, as in the decoder tables.
    pub(crate) fn symbol(&mut self, symbol: usize, after: &[u8], bits: u32) {
        let parts = 1 << bits;
        let start = if symbol == 0 {
            0
        } else {
            parts - u32::from(after[symbol - 1])
        };
        self.put(start, parts - u32::from(after[symbol]), parts);
    }

    /// At most eight high bits go through the range coder (section 5.1.4).
    pub(crate) fn number(&mut self, value: u32, count: u32) {
        debug_assert!(value < count);
        let most = count - 1;
        let bits = (32 - most.leading_zeros()).saturating_sub(8);
        let high = value >> bits;
        self.put(high, high + 1, (most >> bits) + 1);
        self.raw(value & ((1 << bits) - 1), bits);
    }

    /// Least significant bits first, from the end of the frame.
    pub(crate) fn raw(&mut self, mut value: u32, bits: u32) {
        debug_assert!(bits <= 25 && value < 1 << bits);
        let mut left = bits as usize;
        while left > 0 {
            let offset = self.taken % 8;
            let count = left.min(8 - offset);
            if let Some(at) = self.bytes.len().checked_sub(self.taken / 8 + 1) {
                self.bytes[at] |= (value << offset).to_le_bytes()[0];
            }
            self.taken += count;
            value >>= count;
            left -= count;
        }
    }

    /// Since output is still in memory, carry through preceding 0xFF
    /// bytes in place. Each one is cleared when a carry reaches it.
    fn emit(&mut self, bits: u32) {
        if self.next < self.bytes.len() {
            if bits >= 256 {
                for byte in self.bytes[..self.next].iter_mut().rev() {
                    *byte = byte.wrapping_add(1);
                    if *byte != 0 {
                        break;
                    }
                }
            }
            self.bytes[self.next] |= bits.to_le_bytes()[0];
        }
        self.next += 1;
    }

    /// Pick the largest aligned power-of-two interval contained in the
    /// final range. Its low bits can then hold the raw stream (section 5.1.5).
    /// On success return the exact state an independent decoder should see.
    pub(crate) fn finish(mut self) -> Option<u32> {
        if self.used() > self.len() {
            return None;
        }
        let mut mask = (1 << self.size.ilog2()) - 1;
        let mut end = (self.low + mask) & !mask;
        if (end | mask) >= self.low + self.size {
            mask >>= 1;
            end = (self.low + mask) & !mask;
        }
        while end != 0 {
            self.emit(end >> 23);
            end = (end << 8) & 0x7FFF_FFFF;
        }
        (self.next <= self.bytes.len()).then_some(self.size)
    }
}

#[cfg(test)]
mod tests {
    use super::RangeEncoder;
    use crate::range::RangeDecoder;
    use proptest::prelude::*;

    const ODDS: &[u8] = &[110, 67, 29, 12, 4, 0];

    proptest! {
        #[test]
        fn both_ends_meet_at_the_same_bit(
            data in prop_oneof![
                15 => prop::collection::vec((any::<u32>(), 2..=u32::MAX, 0..16_u32), 1..128),
                1 => Just(alloc::vec![(5, u32::MAX, 15); 127]),
            ],
        ) {
            // Up to 16 + 7 + 33 + 15 bits per entry, plus the initial bit.
            let mut bytes = [0; 1152];
            let mut enc = RangeEncoder::new(&mut bytes);
            let mut spent = alloc::vec::Vec::new();
            for &(value, count, n) in &data {
                enc.bit(value & 1 != 0, n + 1);
                enc.symbol(value as usize % ODDS.len(), ODDS, 7);
                enc.number(value % count, count);
                enc.raw(value & ((1 << n) - 1), n);
                spent.push((enc.used(), enc.used_eighths()));
            }
            let used = usize::try_from(enc.used()).unwrap().div_ceil(8);
            prop_assert!(enc.has(0));
            let state = enc.finish().unwrap();

            // Remove all slack between the two streams.
            let mut exact = alloc::vec![0; used];
            let mut enc = RangeEncoder::new(&mut exact);
            for &(value, count, n) in &data {
                enc.bit(value & 1 != 0, n + 1);
                enc.symbol(value as usize % ODDS.len(), ODDS, 7);
                enc.number(value % count, count);
                enc.raw(value & ((1 << n) - 1), n);
            }
            prop_assert_eq!(enc.finish(), Some(state));
            let mut dec = RangeDecoder::new(&exact);
            for (&(value, count, n), expected) in data.iter().zip(spent) {
                prop_assert_eq!(dec.bit(n + 1), value & 1 != 0);
                prop_assert_eq!(usize::from(dec.symbol(ODDS, 7)), value as usize % ODDS.len());
                prop_assert_eq!(dec.number(count), value % count);
                prop_assert_eq!(dec.raw(n), value & ((1 << n) - 1));
                prop_assert_eq!((dec.used(), dec.used_eighths()), expected);
            }
            prop_assert_eq!(dec.state(), state);
            prop_assert!(!dec.is_damaged());
        }
    }

    #[test]
    fn over_budget_is_an_error() {
        let mut data = [0];
        let mut enc = RangeEncoder::new(&mut data);
        enc.raw(0, 25);
        enc.number(1, u32::MAX);
        assert_eq!(enc.finish(), None);
    }

    #[test]
    fn silence_has_the_standard_prefix() {
        let mut data = [0; 2];
        let mut enc = RangeEncoder::new(&mut data);
        enc.bit(true, 15);
        assert!(enc.finish().is_some());
        assert_eq!(data, [255, 254]);
    }
}
