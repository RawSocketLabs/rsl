//! Write the nonzero extent, magnitudes and signs of a 4×4 transform (section 5.11.39).

use alloc::collections::TryReserveError;
use core::slice;

use super::range::Writer;
use crate::tile::cdfs::Coefficients;
use crate::tile::coefficients::{MOST_BY_SYMBOLS, NEAR_BOTH, PLACES_SQUARE, Trace};
use crate::tile::size::TransformSize;
use crate::tile::transform::Direction;

impl Writer<'_> {
    /// Write one transform and return what the next row and column need to know.
    pub(super) fn coefficients(
        &mut self,
        cdfs: &mut Coefficients,
        plane: usize,
        values: &[i32; 16],
        above: Trace,
        left: Trace,
    ) -> Result<Trace, TryReserveError> {
        let color = usize::from(plane != 0);
        let context = Trace::zero_context(
            plane,
            plane != 0,
            slice::from_ref(&above),
            slice::from_ref(&left),
        );
        let order = TransformSize::T4x4.order(Direction::Both);
        let last = order.iter().rposition(|&at| values[usize::from(at)] != 0);
        self.put(&mut cdfs.is_zero[0][context], usize::from(last.is_none()))?;
        let Some(last) = last else {
            return Ok(Trace::default());
        };

        // The last coefficient index has a class, one adaptive bit if
        // the class contains several indices, and then any remaining bits.
        let class = last.bit_width();
        self.put(&mut cdfs.end_16[color][0], class as usize)?;
        if class >= 2 {
            let rest = class - 2;
            self.put(
                &mut cdfs.is_later[0][color][rest as usize],
                (last >> rest) & 1,
            )?;
            self.bits(rest, u32::from(last.to_le_bytes()[0]))?;
        }
        let order = &order[..=last];
        self.levels(cdfs, color, values, order)?;

        let mut sum = 0;
        for &index in order {
            let value = values[usize::from(index)];
            if value == 0 {
                continue;
            }
            if index == 0 {
                let context = match above.sign() + left.sign() {
                    0 => 0,
                    ..0 => 1,
                    _ => 2,
                };
                self.put(
                    &mut cdfs.is_negative[color][context],
                    usize::from(value < 0),
                )?;
            } else {
                self.binary(1 << 14, value < 0)?;
            }
            let level = value.unsigned_abs();
            sum += level;
            if level > u32::from(MOST_BY_SYMBOLS) {
                let number = level - u32::from(MOST_BY_SYMBOLS);
                self.bits(2 * number.ilog2() + 1, number)?;
            }
        }
        Ok(Trace::new(sum, (values[0] != 0).then_some(values[0] < 0)))
    }

    /// Work backwards. Contexts see only the part of the level that was
    /// coded with symbols, even when the remaining magnitude is large.
    fn levels(
        &mut self,
        cdfs: &mut Coefficients,
        color: usize,
        values: &[i32; 16],
        order: &[u16],
    ) -> Result<(), TryReserveError> {
        // Two extra columns and rows hold zeros for neighbors beyond the transform.
        let mut known = [[0u8; 6]; 6];
        for (i, &index) in order.iter().enumerate().rev() {
            let at = usize::from(index);
            let (y, x) = (at / 4, at % 4);
            let level = values[at].unsigned_abs() as usize;
            let base = level.min(3);
            if i + 1 == order.len() {
                let context = match i {
                    0 => 0,
                    1..=2 => 1,
                    3..=4 => 2,
                    _ => 3,
                };
                self.put(&mut cdfs.last[0][color][context], base - 1)?;
            } else {
                let sum: u8 = NEAR_BOTH
                    .iter()
                    .map(|&(dy, dx)| known[y + dy][x + dx].min(3))
                    .sum();
                let context = if i == 0 {
                    0
                } else {
                    usize::from(PLACES_SQUARE[y][x] + sum.div_ceil(2).min(4))
                };
                self.put(&mut cdfs.level[0][color][context], base)?;
            }
            if base == 3 {
                let sum = known[y][x + 1] + known[y + 1][x] + known[y + 1][x + 1];
                let offset = if i == 0 {
                    0
                } else if x < 2 && y < 2 {
                    7
                } else {
                    14
                };
                let context = offset + usize::from(sum.div_ceil(2).min(6));
                for start in [3, 6, 9, 12] {
                    let more = (level - start).min(3);
                    self.put(&mut cdfs.more[0][color][context], more)?;
                    if more != 3 {
                        break;
                    }
                }
            }
            known[y][x] = level.min(usize::from(MOST_BY_SYMBOLS) + 1).to_le_bytes()[0];
        }
        Ok(())
    }
}
