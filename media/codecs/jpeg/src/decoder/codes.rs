//! Finds which value a code stands for (annex C and section F.2.2.3).

use core::ops::{Shl, Shr};

use super::Error;

/// Codes with up to this many bits are found at once.
const SHORT: u32 = 9;

/// The codes of a table.
#[derive(Clone, Debug)]
pub(super) struct Codes {
    /// The value and size of the code that each combination of [`SHORT`] bits starts with. The size is 0 if it is longer.
    short: [(u8, u8); 1 << SHORT],

    /// For each number of bits, where the codes with more bits start, if all are filled up with zeros to 16 bits.
    ends: [u32; 17],

    /// For each number of bits, what to add to a code to get the index of its value. It may wrap around.
    offsets: [u32; 17],

    /// The values, those of the shortest codes first.
    values: [u8; 256],
}

impl Codes {
    /// No codes at all, for scans that need none.
    pub(super) const NONE: &Self = &Self {
        short: [(0, 0); 1 << SHORT],
        ends: [0; 17],
        offsets: [0; 17],
        values: [0; 256],
    };

    /// Those with these values, for how many there are of each number of bits from 1 on. There is a value for each.
    pub(super) fn new(lengths: &[u8; 16], values: &[u8]) -> Result<Self, Error> {
        let mut codes = Self {
            short: [(0, 0); 1 << SHORT],
            ends: [0; 17],
            offsets: [0; 17],
            values: [0; 256],
        };
        let own = codes.values.get_mut(..values.len());
        own.ok_or(Error::Value("Huffman table"))?
            .copy_from_slice(values);

        let mut next = 0_u32;
        let mut index = 0_u32;
        for (size, &count) in (1..=16_u32).zip(lengths) {
            next = next.shl(1_u32);
            codes.offsets[size as usize] = index.wrapping_sub(next);
            for _ in 0..count {
                if size <= SHORT {
                    let free = SHORT - size;
                    let start = next.shl(free) as usize;
                    let same = codes.short.get_mut(start..start + 1_usize.shl(free));
                    let value = codes
                        .values
                        .get(index as usize)
                        .copied()
                        .unwrap_or_default();
                    let size = u8::try_from(size).unwrap_or_default();
                    same.ok_or(Error::Value("Huffman table"))?
                        .fill((value, size));
                }
                next += 1;
                index += 1;
            }
            // There can't be more codes than there are combinations of bits.
            if next > 1_u32.shl(size) {
                return Err(Error::Value("Huffman table"));
            }
            codes.ends[size as usize] = next.shl(16 - size);
        }
        Ok(codes)
    }

    /// The value and size of the code that these bits start with, from the highest one on.
    #[inline]
    pub(super) fn find(&self, bits: u64) -> Option<(u8, u32)> {
        let [high, low, ..] = bits.to_be_bytes();
        let index = u16::from_be_bytes([high, low]).shr(16 - SHORT);
        let (value, size) = self.short[usize::from(index)];
        if size > 0 {
            return Some((value, size.into()));
        }
        self.find_long(bits)
    }

    /// The same for codes with more than [`SHORT`] bits.
    #[cold]
    fn find_long(&self, bits: u64) -> Option<(u8, u32)> {
        let [high, low, ..] = bits.to_be_bytes();
        let bits = u32::from(u16::from_be_bytes([high, low]));
        let size = (SHORT + 1..=16).find(|&size| bits < self.ends[size as usize])?;
        let index = bits
            .shr(16 - size)
            .wrapping_add(self.offsets[size as usize]);
        self.values.get(index as usize).map(|&value| (value, size))
    }
}
