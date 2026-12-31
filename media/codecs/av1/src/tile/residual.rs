//! Goes through the transforms of a block, and makes its samples (sections 5.11.34 to 5.11.36).

use core::ops::{Range, Shl, Shr};

use crate::Error;
use crate::Transforms;
use crate::frame::Quantizer;
use crate::tile::Tile;
use crate::tile::around::Place;
use crate::tile::block::Block;
use crate::tile::canvas::Pixel;
use crate::tile::coefficients::{Coded, Kinds, Trace};
use crate::tile::inverse::Inverse;
use crate::tile::size::{BlockSize, TransformSize, halvings};
use crate::tile::steps::Steps;
use crate::tile::transform::TransformKind;

/// The transforms of a block in one plane.
#[derive(Clone, Copy, Debug)]
struct Transformed {
    plane: usize,

    size: TransformSize,

    /// Whether none of them is smaller than the block.
    is_whole: bool,

    kinds: Kinds,

    steps: Steps,

    /// Whether the samples around are changed before lines are drawn from them, and how: see [`Tile::softens`].
    softens: Option<bool>,
}

impl Block {
    /// Size of this block's transforms in a plane, for both decoding and smoothing its edges.
    pub(super) fn transform_in(
        &self,
        plane: usize,
        is_lossless: bool,
        whole: BlockSize,
    ) -> TransformSize {
        match plane {
            _ if is_lossless => TransformSize::T4x4,
            0 => self.transform,
            _ => whole.transform().coded(),
        }
    }
}

impl<S: Pixel> Tile<'_, S> {
    /// Decodes the samples of a block (`residual`). Large blocks are read in squares of 64x64 samples.
    pub(super) fn read_residual(&mut self, block: &Block) -> Result<(), Error> {
        let layout = self.frame.sequence.layout;
        let (width, height) = block.size.units();
        let planes = if block.chroma.is_some() { 3 } else { 1 };
        if block.is_empty {
            let row = block.row - self.top.0;
            let columns = block.column as usize..(block.column + width) as usize;
            self.state.above.clear(planes, &columns);
            self.left
                .clear(planes, &(row as usize..(row + height) as usize));
        }

        let is_lossless = self.is_lossless(block);
        let quantizer = self.frame.quantizer;
        // This can change from one superblock to the next.
        let current = Quantizer {
            base: self.quantizer,
            ..quantizer
        };
        let segment = &self.segments.all[usize::from(block.segment)];
        let kinds = Kinds {
            are_fewer: self.frame.has_fewer_transforms,
            are_coded: quantizer.index(segment) > 0,
            is_lossless,
            luma: None,
        };
        let index = current.index(segment);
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
                    let size = block.transform_in(plane, is_lossless, whole);
                    let (across, down) = size.units();
                    let (block_across, block_down) = whole.units();
                    let is_whole = across * down >= block_across * block_down;
                    let transformed = Transformed {
                        plane,
                        size,
                        is_whole,
                        kinds,
                        steps: Steps::new(
                            &quantizer,
                            index,
                            plane,
                            self.frame.sequence.bits,
                            is_lossless,
                        ),
                        softens: self.softens(block, plane),
                    };
                    self.read_square(block, &transformed, part, (row, column))?;
                }
            }
        }
        Ok(())
    }

    /// Decodes all transforms in a part of a block that is as large as `part`. `start` is the row and the column of that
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
        if plane == 0
            && block.is_inter()
            && !block.is_empty
            && !transformed.kinds.is_lossless
            && self.frame.transforms == Transforms::Any
        {
            return self.read_leaves(block, *transformed, row, column);
        }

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

    /// Reads the values in the same order as the splits, finishing each subtree before the next (`transform_tree`).
    fn read_leaves(
        &mut self,
        block: &Block,
        transformed: Transformed,
        row: u32,
        column: u32,
    ) -> Result<(), Error> {
        let blocks = &self.state.blocks;
        if row >= blocks.rows || column >= blocks.columns {
            return Ok(());
        }
        let size = transformed.size;
        if size == blocks.split_at(row, column) || size == TransformSize::T4x4 {
            return self.read_transformed(block, &transformed, row, column);
        }
        let smaller = size.split();
        let child = Transformed {
            size: smaller,
            is_whole: false,
            ..transformed
        };
        let (width, height) = size.units();
        let (across, down) = smaller.units();
        for y in (0..height).step_by(down as usize) {
            for x in (0..width).step_by(across as usize) {
                self.read_leaves(block, child, row + y, column + x)?;
            }
        }
        Ok(())
    }

    /// Decodes a transform, whose place is in units of 4 samples of the plane (`transform_block`).
    fn read_transformed(
        &mut self,
        block: &Block,
        transformed: &Transformed,
        row: u32,
        column: u32,
    ) -> Result<(), Error> {
        let Transformed { plane, size, .. } = *transformed;
        let (across, down) = size.units();
        if !block.is_inter() {
            self.predict(block, (plane, size), (row, column), transformed.softens);
        }
        if plane == 0 {
            let end = |start: u32, size: u32| 4 * (start + size) as usize;
            self.bright = (end(row, down), end(column, across));
        }
        if !block.is_empty {
            self.read_values(block, transformed, row, column)?;
        }
        let (x, y) = halvings(self.frame.sequence.layout, plane);
        let (row, column) = (row - self.top.0.shr(y), column - self.top.1.shr(x));
        self.known[plane].add(row..row + down, column..column + across);
        Ok(())
    }

    /// Reads the values of a transform, and adds what they stand for to the prediction.
    fn read_values(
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
        let top = self.top.0.shr(y);
        // Only what is in the frame counts as a neighbor.
        let near = |start: u32, size: u32, end: u32| -> Range<usize> {
            start as usize..(start + size).min(end) as usize
        };
        let above = near(column, across, blocks.columns.shr(x));
        let left = near(row - top, down, blocks.rows.shr(y) - top);
        let mut kinds = transformed.kinds;
        if plane != 0 && block.is_inter() {
            let y = row.shl(y).max(block.row) as usize % 16;
            let x = column.shl(x).max(block.column) as usize % 16;
            kinds.luma = Some(self.luma_kinds[y][x]);
        }
        let coded = self.values.read(
            &mut self.symbols,
            &mut self.cdfs,
            block,
            (plane, size, transformed.is_whole),
            kinds,
            (
                &self.state.above.planes[plane][above],
                &self.left.planes[plane][left],
            ),
        )?;
        if plane == 0 && block.is_inter() && block.chroma.is_some() {
            // An all-zero transform resets the kind as well (`compute_tx_type`).
            let kind = coded.map_or(TransformKind::COSINES, |(value, _)| value.kind);
            let rows = self.luma_kinds.iter_mut().skip(row as usize % 16);
            for row in rows.take(down as usize) {
                row[column as usize % 16..][..across as usize].fill(kind);
            }
        }
        let trace = coded.map_or_else(Trace::default, |(_, trace)| trace);
        let part = |start: u32, size: u32| start as usize..(start + size) as usize;
        self.state.above.set(plane, part(column, across), trace);
        self.left.set(plane, part(row - top, down), trace);
        let Some((Coded { kind, count }, _)) = coded else {
            return Ok(());
        };

        let (width, height) = size.coded().units();
        let values = &mut self.values.all[..(16 * width * height) as usize];
        let order = &size.order(kind.direction())[..count];
        let rows = transformed.steps.undo(values, order, size, kind);
        let inverse = Inverse {
            size,
            kind: (!transformed.kinds.is_lossless).then_some(kind),
            values,
            rows,
        };
        let at = Place::new((row, column), (across, down));
        let bits = self.frame.sequence.bits;
        inverse.add_to(&mut self.state.area(plane, bits, &at));
        values.fill(0);
        Ok(())
    }
}
