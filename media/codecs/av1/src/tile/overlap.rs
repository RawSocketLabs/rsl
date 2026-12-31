//! Overlapped motion compensation (sections 7.11.3.9 and 7.11.3.10).

use super::around::Place;
use super::block::Block;
use super::interpolate::{Region, Rounding, round};
use super::motion::Motion;
use super::size::BlockSize;
use super::tables::OVERLAP;
use super::{Pixel, Tile};
use crate::Error;

impl<S: Pixel> Tile<'_, S> {
    /// Blends samples predicted from the blocks above first, then those from the left.
    pub(super) fn overlap(
        &mut self,
        block: &Block,
        plane: usize,
        size: BlockSize,
        at: Place,
    ) -> Result<(), Error> {
        let (dx, dy) = self.frame.sequence.layout.step(plane);
        let (width, height) = block.size.units();
        let (w, h) = block.size.logs();
        for above in [true, false] {
            let (start, end, limit) = if above {
                if block.row == self.rows.start || (size as usize) < BlockSize::B8x8 as usize {
                    continue;
                }
                (
                    block.column,
                    (block.column + width).min(self.columns.end),
                    w.min(4),
                )
            } else {
                if block.column == self.columns.start {
                    continue;
                }
                (block.row, (block.row + height).min(self.rows.end), h.min(4))
            };
            let mut pos = start;
            let mut count = 0;
            while count < limit && pos < end {
                let neighbor = if above {
                    self.state.blocks.get(block.row - 1, pos | 1)
                } else {
                    self.state.blocks.get(pos | 1, block.column - 1)
                };
                let (w, h) = neighbor.size.units();
                let step = if above { w } else { h }.clamp(2, 16);
                if neighbor.is_inter() {
                    let part = if above {
                        let column = (4 * pos / dx) as usize;
                        Place {
                            column,
                            row: at.row,
                            width: ((4 * step / dx) as usize).min(at.column + at.width - column),
                            height: (at.height / 2).min(32 / dy as usize),
                        }
                    } else {
                        let row = (4 * pos / dy) as usize;
                        Place {
                            column: at.column,
                            row,
                            width: (at.width / 2).min(32 / dx as usize),
                            height: ((4 * step / dy) as usize).min(at.row + at.height - row),
                        }
                    };
                    self.predict_overlap(plane, part, neighbor.motion(), above)?;
                    count += 1;
                }
                pos += step;
            }
        }
        Ok(())
    }

    /// Only the neighbor's first reference and translation apply, even when it used a pair or a warp.
    fn predict_overlap(
        &mut self,
        plane: usize,
        at: Place,
        motion: Motion,
        above: bool,
    ) -> Result<(), Error> {
        let refs = &mut self.state.references;
        let source = refs.frames[usize::from(motion.references[0] - 1)]
            .as_ref()
            .ok_or(Error::NoReference)?;
        refs.is_damaged |= source.is_damaged;
        let samples = S::plane(&source.picture, plane).ok_or(Error::NoReference)?;
        let bits = self.frame.sequence.bits;
        let region = Region {
            plane,
            at,
            rounding: Rounding::new(bits, false),
        };
        let prediction = &mut self.state.predictions.first;
        region.translate(
            self.frame,
            &source.frame.size,
            samples,
            motion,
            motion.vectors[0],
            prediction,
        );
        let length = if above { at.height } else { at.width };
        let weights = &OVERLAP[length - 2..][..length];
        let mut dest = self.state.picture.stored_mut(plane);
        let max = (1_i32 << bits) - 1;
        for (y, row) in dest.rows_mut().skip(at.row).take(at.height).enumerate() {
            for (x, sample) in row[at.column..][..at.width].iter_mut().enumerate() {
                let weight = i32::from(weights[if above { y } else { x }]);
                let other = prediction[y * at.width + x].clamp(0, max);
                *sample = S::of(round(weight * sample.value() + (64 - weight) * other, 6));
            }
        }
        Ok(())
    }
}
