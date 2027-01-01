//! Writes the nonzero coefficients of one block in reverse scan order (section 9.2, CAVLC).

use core::ops::{BitOr, Shl, Shr};

use super::output::Output;
use crate::decoder::codes::{DC_FOUR, DC_FOUR_ZERO_CODES, FEW, MANY, RUN_CODES, SOME, ZERO_CODES};

/// A code in the same tables that the decoder reads, with spaces removed at compile time.
#[derive(Clone, Copy)]
struct Word {
    value: u16,

    /// Zero where there is no such code.
    width: u8,
}

impl Word {
    const fn table<const N: usize>(entries: &[&str]) -> [Self; N] {
        let mut all = [Self { value: 0, width: 0 }; N];
        let mut index = 0;
        while index < entries.len() {
            let mut letters = entries[index].as_bytes();
            while let [bit, rest @ ..] = letters {
                letters = rest;
                if *bit != b' ' {
                    all[index].value = all[index].value * 2 + (*bit - b'0') as u16;
                    all[index].width += 1;
                }
            }
            index += 1;
        }
        all
    }

    const fn rows<const M: usize, const N: usize>(entries: &[&[&str]; M]) -> [[Self; N]; M] {
        let mut rows = [Self::table(&[]); M];
        let mut index = 0;
        while index < M {
            rows[index] = Self::table(entries[index]);
            index += 1;
        }
        rows
    }

    fn write(self, out: &mut Output) {
        debug_assert!(self.width > 0);
        out.put(self.value.into(), self.width.into());
    }
}

/// A prefix longer than 15 bits of zero is forbidden in Constrained Baseline. Try a coarser quantizer.
#[derive(Debug)]
pub(super) struct TooLarge;

impl Output {
    /// The levels in scan order, including zeros. A block of four holds the DC levels of a plane of color.
    /// Returns the number of nonzeros for the blocks next to this one.
    pub(super) fn residual(&mut self, levels: &[i32], near: u8) -> Result<u8, TooLarge> {
        static ZEROS: [[Word; 16]; 15] = Word::rows(&ZERO_CODES);
        static COLOR: [[Word; 4]; 3] = Word::rows(&DC_FOUR_ZERO_CODES);
        static RUNS: [[Word; 15]; 7] = Word::rows(&RUN_CODES);

        let mut positions = [0; 16];
        let mut count = 0;
        for (at, &level) in levels.iter().enumerate() {
            positions[count] = at;
            count += usize::from(level != 0);
        }
        let positions = &positions[..count];
        let ones = positions
            .iter()
            .rev()
            .take(3)
            .take_while(|&&at| levels[at].unsigned_abs() == 1)
            .count();
        let color = levels.len() == 4;
        self.counts(near, color, count, ones);
        let Some(&last) = positions.last() else {
            return Ok(0);
        };
        for &at in positions[count - ones..].iter().rev() {
            self.flag(levels[at] < 0);
        }

        // The first non-trailing coefficient cannot be 1 or -1 unless there were three trailing ones.
        let mut size = u32::from(count > 10 && ones < 3);
        for (i, &at) in positions[..count - ones].iter().rev().enumerate() {
            let value = levels[at];
            let magnitude = value.unsigned_abs();
            let code =
                2 * (magnitude - 1) + u32::from(value < 0) - 2 * u32::from(i == 0 && ones < 3);
            self.level(code, size)?;
            size = size.max(1);
            if size < 6 && magnitude > 3_u32.shl(size - 1) {
                size += 1;
            }
        }

        let mut left = last + 1 - count;
        if count < levels.len() {
            let zeros = if color {
                COLOR[count - 1][left]
            } else {
                ZEROS[count - 1][left]
            };
            zeros.write(self);
        }
        for pair in positions.windows(2).rev() {
            if left == 0 {
                break;
            }
            let run = pair[1] - pair[0] - 1;
            RUNS[left.min(7) - 1][run].write(self);
            left -= run;
        }
        Ok(count.to_le_bytes()[0])
    }

    /// Table 9-5, selected by the neighbors' nonzero counts.
    fn counts(&mut self, near: u8, color: bool, count: usize, ones: usize) {
        static TABLES: [[Word; 68]; 3] =
            [Word::table(&FEW), Word::table(&SOME), Word::table(&MANY)];
        static COLOR: [Word; 20] = Word::table(&DC_FOUR);
        let code = 4 * count + ones;
        if color {
            COLOR[code].write(self);
        } else if near >= 8 {
            self.put(
                if count == 0 {
                    3
                } else {
                    u32::from(code.to_le_bytes()[0]) - 4
                },
                6,
            );
        } else {
            let table = usize::from(near >= 2) + usize::from(near >= 4);
            TABLES[table][code].write(self);
        }
    }

    /// Inverse of the level parsing process in section 9.2.2. With no regular suffix, prefix 14 carries four more bits.
    fn level(&mut self, code: u32, size: u32) -> Result<(), TooLarge> {
        let prefix = code.shr(size);
        if prefix < 14 || (prefix == 14 && size != 0) {
            let one = 1_u32.shl(size);
            self.put(one.bitor(code % one), prefix + 1 + size);
        } else if size == 0 && code < 30 {
            self.put(16 + code - 14, 19);
        } else {
            let rest = code - if size == 0 { 30 } else { 15_u32.shl(size) };
            if rest >= 4096 {
                return Err(TooLarge);
            }
            self.put(4096 + rest, 28);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::Bits;
    use crate::decoder::levels::Levels;

    fn round_trip(out: &mut Output, levels: &[i32], near: u8) {
        out.clear();
        let count = out.residual(levels, near).unwrap();
        out.finish();
        let mut bits = Bits::new(out.bytes()).unwrap();
        let mut read = Levels::new(8);
        if levels.len() == 4 {
            read.read_dc(&mut bits, 4).unwrap();
        } else {
            read.read(&mut bits, near, levels.len()).unwrap();
        }
        bits.finish().unwrap();
        assert_eq!(count, read.count());
        let mut decoded = [0; 16];
        for (at, value) in read.iter() {
            decoded[at] = value;
        }
        assert_eq!(levels, &decoded[..levels.len()]);
    }

    #[test]
    fn every_pattern_of_zeros_and_every_count_table() {
        let mut out = Output::default();
        for mask in 0..=u16::MAX {
            let mut levels = [0; 16];
            for (at, value) in levels.iter_mut().enumerate() {
                if mask & 1_u16.shl(at) != 0 {
                    *value = [1, -1, 3, -4, -1, 1, -1, 18][at % 8];
                }
            }
            for near in [0, 2, 7, 8] {
                round_trip(&mut out, &levels, near);
            }
            if mask < 16 {
                round_trip(&mut out, &levels[..4], 0);
            }
        }
    }

    #[test]
    fn either_sign_and_the_limits_of_the_longest_prefix() {
        let mut out = Output::default();
        for value in -2064..=2064 {
            round_trip(&mut out, &[value, 0, 1, -1], 0);
        }
        for value in [-2065, 2065] {
            out.clear();
            assert!(out.residual(&[value, 0, 1, -1], 0).is_err());
        }
        let mut levels = [1; 15];
        levels[..8].copy_from_slice(&[2490, -2500, 51, -25, 13, -7, 4, -2]);
        round_trip(&mut out, &levels, 16);
    }
}
