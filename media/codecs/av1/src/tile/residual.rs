//! Goes through the transforms of a block (sections 5.11.34 to 5.11.36).

use core::ops::{Range, Shr};

use crate::Error;
use crate::tile::Tile;
use crate::tile::block::Block;
use crate::tile::coefficients::{Kinds, Trace};
use crate::tile::size::{BlockSize, TransformSize, halvings};

/// The transforms of a block in one plane.
#[derive(Clone, Copy, Debug)]
struct Transformed {
    plane: usize,

    size: TransformSize,

    /// Whether none of them is smaller than the block.
    is_whole: bool,

    kinds: Kinds,
}

impl Tile<'_> {
    /// Reads the values of a block (`residual`). Large blocks are read in squares of 64x64 samples.
    pub(super) fn read_residual(&mut self, block: &Block) -> Result<(), Error> {
        let layout = self.frame.sequence.layout;
        let (width, height) = block.size.units();
        let planes = if block.chroma.is_some() { 3 } else { 1 };
        if block.is_empty {
            let row = block.row - self.top(block);
            let columns = block.column as usize..(block.column + width) as usize;
            self.state.above.clear(planes, &columns);
            self.left
                .clear(planes, &(row as usize..(row + height) as usize));
            return Ok(());
        }

        let is_lossless = self.is_lossless(block);
        let quantizer = self.frame.quantizer;
        let segment = &self.segments.all[usize::from(block.segment)];
        let kinds = Kinds {
            are_fewer: self.frame.has_fewer_transforms,
            are_coded: quantizer.index(segment) > 0,
            is_lossless,
        };
        let square = if block.size.longest() == 5 {
            BlockSize::B64x64
        } else {
            block.size
        };
        for row in (0..height).step_by(16) {
            for column in (0..width).step_by(16) {
                for plane in 0..planes {
                    let (Some(whole), Some(part)) = (
                        block.size.in_plane(layout, plane),
                        square.in_plane(layout, plane),
                    ) else {
                        return Err(Error::Value("partition"));
                    };
                    let size = match plane {
                        _ if is_lossless => TransformSize::T4x4,
                        0 => block.transform,
                        _ => whole.transform().coded(),
                    };
                    let (across, down) = size.units();
                    let (block_across, block_down) = whole.units();
                    let is_whole = across * down >= block_across * block_down;
                    let transformed = Transformed {
                        plane,
                        size,
                        is_whole,
                        kinds,
                    };
                    self.read_square(block, &transformed, part, (row, column))?;
                }
            }
        }
        Ok(())
    }

    /// The first row of the superblock that a block is in.
    fn top(&self, block: &Block) -> u32 {
        let side = if self.frame.sequence.has_large_blocks {
            32
        } else {
            16
        };
        block.row / side * side
    }

    /// Reads all transforms in a part of a block that is as large as `part`. `start` is the row and the column of that
    /// part in the block, in units of 4 samples of brightness.
    fn read_square(
        &mut self,
        block: &Block,
        transformed: &Transformed,
        part: BlockSize,
        start: (u32, u32),
    ) -> Result<(), Error> {
        let Transformed { plane, size, .. } = *transformed;
        let (x, y) = halvings(self.frame.sequence.layout, plane);
        let (across, down) = size.units();
        let (width, height) = part.units();
        let row = block.row.shr(y) + start.0.shr(y);
        let column = block.column.shr(x) + start.1.shr(x);
        // What starts outside of the frame isn't coded.
        let rows = row..(row + height).min(self.state.blocks.rows.shr(y));
        let columns = column..(column + width).min(self.state.blocks.columns.shr(x));
        for row in rows.step_by(down as usize) {
            for column in columns.clone().step_by(across as usize) {
                self.read_transformed(block, transformed, row, column)?;
            }
        }
        Ok(())
    }

    /// Reads a transform, whose place is in units of 4 samples of the plane (`transform_block`).
    fn read_transformed(
        &mut self,
        block: &Block,
        transformed: &Transformed,
        row: u32,
        column: u32,
    ) -> Result<(), Error> {
        let Transformed { plane, size, .. } = *transformed;
        let (x, y) = halvings(self.frame.sequence.layout, plane);
        let (across, down) = size.units();
        let blocks = &self.state.blocks;
        let top = self.top(block).shr(y);
        // Only what is in the frame counts as a neighbor.
        let near = |start: u32, size: u32, end: u32| -> Range<usize> {
            start as usize..(start + size).min(end) as usize
        };
        let above = near(column, across, blocks.columns.shr(x));
        let left = near(row - top, down, blocks.rows.shr(y) - top);
        let coded = self.values.read(
            &mut self.symbols,
            &mut self.cdfs,
            block,
            (plane, size, transformed.is_whole),
            transformed.kinds,
            (
                &self.state.above.planes[plane][above],
                &self.left.planes[plane][left],
            ),
        )?;
        let trace = coded.map_or_else(Trace::default, |(_, trace)| trace);
        let part = |start: u32, size: u32| start as usize..(start + size) as usize;
        self.state.above.set(plane, part(column, across), trace);
        self.left.set(plane, part(row - top, down), trace);
        if coded.is_some() {
            let (width, height) = size.coded().units();
            self.values.all[..(16 * width * height) as usize].fill(0);
        }
        Ok(())
    }
}
