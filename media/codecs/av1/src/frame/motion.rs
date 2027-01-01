//! How a whole frame moves.

use core::ops::{BitAnd, Shl, Shr};

use crate::Error;
use crate::bits::Bits;

/// How a frame moves as compared to one of its references (`global_motion_params`). Blocks can move like this without
/// saying it each for itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Motion {
    /// What movements the numbers can describe (`GmType`).
    pub kind: MotionKind,

    /// The numbers (`gm_params`), in units of 1/65536 sample. A sample at x and y comes from
    /// `params[2] * x + params[3] * y + params[0]` and `params[4] * x + params[5] * y + params[1]`.
    pub params: [i32; 6],
}

/// Which movements there are, each one with all those before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MotionKind {
    /// Nothing moves (`IDENTITY`).
    Still,

    /// Everything moves by the same distance (`TRANSLATION`).
    Shift,

    /// The frame can also be turned, and get larger or smaller (`ROTZOOM`).
    Zoom,

    /// It can also be slanted, and stretched in one direction (`AFFINE`).
    Affine,
}

impl MotionKind {
    fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        if !bits.flag()? {
            return Ok(Self::Still);
        }
        let is_zoom = bits.flag()?;
        if is_zoom {
            return Ok(Self::Zoom);
        }
        let is_shift = bits.flag()?;
        Ok(if is_shift { Self::Shift } else { Self::Affine })
    }
}

impl Motion {
    /// The frame doesn't move.
    pub(crate) const STILL: Self = Self {
        kind: MotionKind::Still,
        params: [0, 0, ONE, 0, 0, ONE],
    };

    /// Reads it. `previous` is the one of the frame that this one builds on, or [`STILL`](Self::STILL), and `is_precise`
    /// tells whether vectors can have eighths of a sample.
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        previous: &Self,
        is_precise: bool,
    ) -> Result<Self, Error> {
        let kind = MotionKind::read(bits)?;
        let mut params = Self::STILL.params;
        let mut read = |at: usize, range: Range| -> Result<i32, Error> {
            let base = if at % 3 == 2 { ONE } else { 0 };
            range.read(bits, previous.params[at], base)
        };
        if kind >= MotionKind::Zoom {
            params[2] = read(2, Range::TURN)?;
            params[3] = read(3, Range::TURN)?;
            (params[4], params[5]) = if kind == MotionKind::Affine {
                (read(4, Range::TURN)?, read(5, Range::TURN)?)
            } else {
                (-params[3], params[2])
            };
        }
        let range = match kind {
            MotionKind::Still => return Ok(Self { kind, params }),
            MotionKind::Shift if is_precise => Range { bits: 9, shift: 13 },
            MotionKind::Shift => Range { bits: 8, shift: 14 },
            _ => Range {
                bits: 12,
                shift: 10,
            },
        };
        params[0] = read(0, range)?;
        params[1] = read(1, range)?;
        Ok(Self { kind, params })
    }
}

/// A factor of 1.
const ONE: i32 = 1 << 16;

/// What values one of the numbers can have.
#[derive(Clone, Copy)]
struct Range {
    /// The largest one takes one bit more than these (`absBits`).
    bits: u32,

    /// How many of the lowest bits are always 0 (`precDiff`).
    shift: u32,
}

impl Range {
    /// The one of all factors.
    const TURN: Self = Self { bits: 12, shift: 1 };

    /// Reads a number near a `previous` one. Both are counted from `base` on (`read_global_param`).
    fn read(self, bits: &mut Bits<'_>, previous: i32, base: i32) -> Result<i32, Error> {
        let most = 1_i32.shl(self.bits);
        let near = (previous - base).shr(self.shift) + most;
        let near = u32::try_from(near).map_err(|_| Error::Value("gm_params"))?;
        let value = Self::read_near(bits, 2 * most.unsigned_abs() + 1, near)?;
        Ok((value.cast_signed() - most).shl(self.shift) + base)
    }

    /// Reads a number below `count`, with fewer bits the closer it is to `near`
    /// (`decode_unsigned_subexp_with_ref`).
    fn read_near(bits: &mut Bits<'_>, count: u32, near: u32) -> Result<u32, Error> {
        // Numbers are taken in turns from both sides of it, and then from what is left on the longer one.
        let distance = Self::read_distance(bits, count)?;
        let last = count - 1;
        let from = |near: u32| {
            if distance > 2 * near {
                distance
            } else if distance.bitand(1) == 1 {
                near - distance.div_ceil(2)
            } else {
                near + distance / 2
            }
        };
        Ok(if 2 * near <= count {
            from(near)
        } else {
            last - from(last - near)
        })
    }

    /// Reads a number below `count`, with fewer bits the smaller it is (`decode_subexp`).
    fn read_distance(bits: &mut Bits<'_>, count: u32) -> Result<u32, Error> {
        let mut start = 0;
        let mut len = 3;
        loop {
            let size = 1_u32.shl(len);
            if count <= start + 3 * size {
                return Ok(start + bits.below(count - start)?);
            }
            if !bits.flag()? {
                return Ok(start + bits.take(len)?);
            }
            // The first two parts have the same size, and each one after them has twice that of the last.
            if start > 0 {
                len += 1;
            }
            start += size;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Range;
    use crate::bits::Bits;

    /// The closer a number is to the previous one, the shorter it is, and each has its own bits.
    #[test]
    fn numbers_are_counted_from_the_previous_one_on() {
        // Below 9, the first seven numbers have three bits and the others four.
        let codes = [0, 1, 2, 3, 4, 5, 6, 0b1110, 0b1111]
            .map(|code: u8| if code < 7 { code << 5 } else { code << 4 });
        let read = |near| codes.map(|code| Range::read_near(&mut Bits::new(&[code]), 9, near));
        assert_eq!(read(0), [0, 1, 2, 3, 4, 5, 6, 7, 8].map(Ok));
        assert_eq!(read(1), [1, 0, 2, 3, 4, 5, 6, 7, 8].map(Ok));
        assert_eq!(read(4), [4, 3, 5, 2, 6, 1, 7, 0, 8].map(Ok));
        assert_eq!(read(5), [5, 6, 4, 7, 3, 8, 2, 1, 0].map(Ok));
        assert_eq!(read(8), [8, 7, 6, 5, 4, 3, 2, 1, 0].map(Ok));
    }
}
