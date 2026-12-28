//! The levels of a block, which are its frequencies before they are scaled.
//!
//! How to read them is here for slices in which each number has its own bits (section 9.2, CAVLC). For the others, see
//! [`Arithmetic::levels`](crate::decoder::arithmetic::Arithmetic::levels).

use core::ops::{Add, BitAnd, Neg, Shl, Shr};

use crate::Error;
use crate::bits::Bits;
use crate::decoder::codes::{
    COUNTS, Codes, DC_EIGHT_COUNTS, DC_EIGHT_ZEROS, DC_FOUR_COUNTS, DC_FOUR_ZEROS, RUNS, ZEROS,
};

/// The levels of a block that are not 0.
pub(crate) struct Levels {
    values: [i32; 64],

    /// Where each of them is in the order of the scan.
    places: [u8; 64],

    /// How many there are.
    count: usize,

    /// How many zeros the longest code for a level may start with.
    most_zeros: u32,
}

impl Levels {
    /// None so far. `bits` is how many bits a sample has at most.
    pub(crate) fn new(bits: u8) -> Self {
        Self {
            values: [0; 64],
            places: [0; 64],
            count: 0,
            // Clause 9.2.2.1 says that real streams don't need more.
            most_zeros: 11 + u32::from(bits),
        }
    }

    /// Where each level is in the order of the scan, and the level.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (usize, i32)> {
        let places = self.places[..self.count].iter();
        places
            .zip(&self.values)
            .map(|(&place, &level)| (place.into(), level))
    }

    /// Makes it empty.
    pub(crate) fn clear(&mut self) {
        self.count = 0;
    }

    /// Adds a level at this place, which is still to be [set](Self::values_mut).
    pub(crate) fn add(&mut self, place: u8) {
        self.places[self.count] = place;
        self.count += 1;
    }

    /// The levels, in the order in which they were added.
    pub(crate) fn values_mut(&mut self) -> &mut [i32] {
        &mut self.values[..self.count]
    }

    /// How many there are.
    pub(crate) fn count(&self) -> u8 {
        self.count.to_le_bytes()[0]
    }

    /// Reads a block that can have `most` levels, which is 15 or 16, and says how many it has. The blocks around it
    /// have `near`.
    pub(crate) fn read(&mut self, bits: &mut Bits<'_>, near: u8, most: usize) -> Result<u8, Error> {
        let count = match near {
            0..2 => bits.code(&COUNTS[0], NAME)?,
            2..4 => bits.code(&COUNTS[1], NAME)?,
            4..8 => bits.code(&COUNTS[2], NAME)?,
            _ => match bits.byte(6)? {
                0b00_0011 => 0,
                // One less than the count, and the trailing ones, of which there can't be more than levels.
                code if code.bitand(3) <= code.shr(2_u32) + 1 => code + 4,
                _ => return Err(Error::Value(NAME)),
            },
        };
        self.fill(bits, count, most, &ZEROS)?;
        Ok(count.shr(2_u32))
    }

    /// Reads the DC levels of a plane of color, of which there can be `most`: 4 in 4:2:0 and 8 in 4:2:2.
    pub(crate) fn read_dc(&mut self, bits: &mut Bits<'_>, most: usize) -> Result<(), Error> {
        if most == 4 {
            let count = bits.code(&DC_FOUR_COUNTS, NAME)?;
            self.fill(bits, count, most, &DC_FOUR_ZEROS)
        } else {
            let count = bits.code(&DC_EIGHT_COUNTS, NAME)?;
            self.fill(bits, count, most, &DC_EIGHT_ZEROS)
        }
    }

    /// Reads as many levels as `count` says, and where they are. `zeros` has the codes for how many zeros come before
    /// the last one of them.
    fn fill(
        &mut self,
        bits: &mut Bits<'_>,
        count: u8,
        most: usize,
        zeros: &[Codes],
    ) -> Result<(), Error> {
        let ones = usize::from(count.bitand(3));
        self.count = usize::from(count.shr(2_u32));
        if self.count == 0 {
            return Ok(());
        }
        if self.count > most {
            return Err(Error::Value(NAME));
        }
        self.read_levels(bits, ones)?;
        let mut left = if self.count < most {
            bits.code(&zeros[self.count - 1], "total_zeros")?
        } else {
            0
        };
        let last = self.count + usize::from(left);
        // The codes are for blocks with 16 levels, but some have 15.
        if last > most {
            return Err(Error::Value("total_zeros"));
        }
        let mut place = last.to_le_bytes()[0];
        for index in 0..self.count {
            place -= 1;
            self.places[index] = place;
            if left > 0 && index + 1 < self.count {
                let run = bits.code(&RUNS[usize::from(left.min(7)) - 1], "run_before")?;
                left = left.checked_sub(run).ok_or(Error::Value("run_before"))?;
                place -= run;
            }
        }
        Ok(())
    }

    /// Section 9.2.2. The first `ones` levels are 1 or -1.
    fn read_levels(&mut self, bits: &mut Bits<'_>, ones: usize) -> Result<(), Error> {
        for level in &mut self.values[..ones] {
            *level = if bits.flag()? { -1 } else { 1 };
        }
        // How many bits come after the zeros and the 1 of a code. It grows with the levels.
        let mut size = u32::from(self.count > 10 && ones < 3);
        for index in ones..self.count {
            let zeros = bits.zeros(self.most_zeros, "level_prefix")?;
            let length = match zeros {
                14 if size == 0 => 4,
                0..15 => size,
                _ => zeros - 3,
            };
            let rest = if length > 0 { bits.take(length)? } else { 0 };
            let mut code = zeros.min(15).shl(size).add(rest);
            if zeros >= 15 && size == 0 {
                code += 15;
            }
            if zeros >= 16 {
                code += 1_u32.shl(zeros - 3) - 4096;
            }
            if index == ones && ones < 3 {
                // It is not 1 or -1, or it would be one of the trailing ones.
                code += 2;
            }
            // 1, -1, 2, -2 and so on.
            let size_of_level = (code.shr(1_u32) + 1).cast_signed();
            self.values[index] = if code.bitand(1) == 0 {
                size_of_level
            } else {
                size_of_level.neg()
            };
            size = size.max(1);
            if size < 6 && size_of_level > 3_i32.shl(size - 1) {
                size += 1;
            }
        }
        Ok(())
    }
}

/// What the standard calls the number that says how many levels there are.
const NAME: &str = "coeff_token";
