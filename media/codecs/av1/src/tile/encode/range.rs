//! AV1 range coding, the inverse of the symbol decoder in section 8.2.

use alloc::collections::TryReserveError;
use alloc::vec::Vec;

use crate::tile::cdfs::Cdf;
use crate::tile::symbols::split;

/// An interval on the raw bitstream, in the opposite direction to `SymbolValue`.
pub(super) struct Writer<'a> {
    /// Emitted prefix. A carry can still change its last bytes.
    bytes: &'a mut Vec<u8>,

    /// Bottom of the interval, with 15 fractional bits.
    low: u64,

    /// Width of the interval, normalized into 32768..=65535.
    range: u32,

    /// Prefix bits still in `low`, excluding the 15 fractional bits.
    pending: u32,
}

impl<'a> Writer<'a> {
    /// Reuse the storage from the preceding tile.
    pub(super) fn new(bytes: &'a mut Vec<u8>) -> Self {
        bytes.clear();
        Self {
            bytes,
            low: 0,
            range: 1 << 15,
            pending: 0,
        }
    }

    /// One adaptive symbol. The last value always has an upper cumulative limit of 32768.
    pub(super) fn put<const N: usize>(
        &mut self,
        cdf: &mut Cdf<N>,
        value: usize,
    ) -> Result<(), TryReserveError> {
        let high = if value == 0 {
            self.range
        } else {
            split(self.range, cdf.above(value - 1), N - value)
        };
        let low = split(self.range, cdf.above(value), N - 1 - value);
        self.narrow(low, high)?;
        cdf.adapt(value);
        Ok(())
    }

    /// A fixed binary decision, including partitions on the edge of the frame.
    pub(super) fn binary(&mut self, above: u16, yes: bool) -> Result<(), TryReserveError> {
        let limit = split(self.range, above, 1);
        if yes {
            self.narrow(0, limit)
        } else {
            self.narrow(limit, self.range)
        }
    }

    /// Equiprobable bits, most significant first.
    pub(super) fn bits(&mut self, count: u32, value: u32) -> Result<(), TryReserveError> {
        for i in (0..count).rev() {
            self.binary(1 << 14, (value >> i) & 1 != 0)?;
        }
        Ok(())
    }

    /// Map [low, high) on the inverted decoder scale to the forward interval and normalize.
    fn narrow(&mut self, low: u32, high: u32) -> Result<(), TryReserveError> {
        let width = high - low;
        let shift = width.leading_zeros() - 16;
        self.low = (self.low + u64::from(self.range - high)) << shift;
        self.range = width << shift;
        self.pending += shift;
        while self.pending >= 8 {
            self.pending -= 8;
            let keep = self.pending + 15;
            self.byte(self.low >> keep)?;
            self.low &= (1 << keep) - 1;
        }
        Ok(())
    }

    /// A later narrowing may carry into the prefix. Walking through a run of
    /// 0xff clears it, so total carry work is linear in the output length.
    fn byte(&mut self, word: u64) -> Result<(), TryReserveError> {
        let mut carry = word >> 8;
        if carry != 0 {
            for byte in self.bytes.iter_mut().rev() {
                carry += u64::from(*byte);
                *byte = carry.to_le_bytes()[0];
                carry >>= 8;
                if carry == 0 {
                    break;
                }
            }
            debug_assert_eq!(carry, 0);
        }
        self.bytes.try_reserve(1)?;
        self.bytes.push(word.to_le_bytes()[0]);
        Ok(())
    }

    /// Choose the first code point in the interval with fractional bits
    /// 100...0. The interval is at least one unit wide, so one always fits.
    pub(super) fn finish(mut self) -> Result<(), TryReserveError> {
        let prefix = (self.low + 0x3fff) >> 15;
        self.byte((2 * prefix + 1) << (7 - self.pending))
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::Writer;
    use crate::tile::cdfs::cdf;
    use crate::tile::symbols::Symbols;

    #[test]
    fn an_empty_tile_is_just_the_end_marker() {
        let mut bytes = Vec::new();
        Writer::new(&mut bytes).finish().expect("one byte");
        assert_eq!(bytes, [0x80]);
    }

    #[test]
    fn symbols_and_literals_share_every_possible_end_position() {
        let initial = cdf([1, 2, 12_000, 13_980, 28_005, 32_767, 32_768]);
        let mut ends = [false; 8];
        let mut bytes = Vec::new();
        for count in (0..160).chain([1_000, 10_000]) {
            let mut writer = Writer::new(&mut bytes);
            let mut table = initial;
            for i in 0..count {
                writer.put(&mut table, i % 7).expect("adaptive");
                writer.binary(400, i % 3 == 0).expect("fixed");
                writer
                    .bits(9, u32::try_from(i % 512).expect("nine bits"))
                    .expect("literal");
            }
            ends[writer.pending as usize] = true;
            writer.finish().expect("end");
            let mut symbols = Symbols::new(&bytes, true);
            let mut table = initial;
            for i in 0..count {
                assert_eq!(symbols.next(&mut table), i % 7, "{count} at {i}");
                assert_eq!(symbols.is_with(400), i % 3 == 0);
                assert_eq!(symbols.bits(9) as usize, i % 512);
            }
            symbols.finish().expect("trailing bit");
        }
        assert_eq!(ends, [true; 8]);
    }

    #[test]
    fn a_carry_can_cross_several_bytes() {
        let mut bytes = Vec::new();
        let mut writer = Writer::new(&mut bytes);
        for byte in [7, 255, 255, 255, 256 + 4] {
            writer.byte(byte).expect("byte");
        }
        assert_eq!(bytes, [8, 0, 0, 0, 4]);
    }
}
