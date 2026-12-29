//! Predicts the samples of a transform from those around it (section 7.11).

use core::ops::{BitAnd, Not, Shl, Shr};

use crate::tile::Tile;
use crate::tile::around::{Around, Near, Place};
use crate::tile::block::{Block, Mode, Palette};
use crate::tile::canvas::Pixel;
use crate::tile::size::{TransformSize, halvings};

/// The most samples along a transform of color that takes its contrast from brightness.
const MOST_SIDE: usize = 32;

impl Mode {
    /// Whether it goes smoothly from one edge to the other.
    const fn is_smooth(self) -> bool {
        matches!(
            self,
            Self::Smooth | Self::SmoothVertical | Self::SmoothHorizontal
        )
    }
}

impl<S: Pixel> Tile<'_, S> {
    /// Whether the samples around a block are changed before lines are drawn from them. If so, says whether one of the blocks
    /// there goes smoothly (`get_filter_type`).
    pub(super) fn softens(&self, block: &Block, plane: usize) -> Option<bool> {
        let mode = if plane == 0 {
            block.mode
        } else {
            block.chroma?.mode
        };
        if mode.direction().is_none() || !self.frame.sequence.has_intra_edge_filter {
            return None;
        }
        let (across, down) = halvings(self.frame.sequence.layout, plane);
        let is_smooth = |row, column| {
            let near = self.state.blocks.get(row, column);
            if plane == 0 {
                near.mode.is_smooth()
            } else {
                near.chroma.is_some_and(|chroma| chroma.mode.is_smooth())
            }
        };
        // Blocks that share their color with others start where the first of these does. Of those around, the last one has
        // the color.
        let first = |at: u32, half: u8| at.bitand(u32::from(half).not());
        let last = |at: u32, half: u8| first(at, half) + u32::from(half);
        let (row, column) = (first(block.row, down), first(block.column, across));
        let is_above = row > self.rows.start && is_smooth(row - 1, last(block.column, across));
        let is_left = column > self.columns.start && is_smooth(last(block.row, down), column - 1);
        Some(is_above || is_left)
    }

    /// Which samples around a transform can be used. Its place is in units of 4 samples of the plane.
    fn near(&self, (plane, size): (usize, TransformSize), (row, column): (u32, u32)) -> Near {
        let (x, y) = halvings(self.frame.sequence.layout, plane);
        let (across, down) = size.units();
        let blocks = &self.state.blocks;
        let (rows, columns) = (blocks.rows.shr(y), blocks.columns.shr(x));
        let (top, first) = (self.top.0.shr(y), self.top.1.shr(x));
        let known = &self.known[plane];
        let has_more_above = known.has_above_right(row - top, column - first + across);
        let has_more_left = known.has_below_left(row - top + down, column - first);
        // Up to twice the length of the transform, but only what is in the frame.
        let count = |is_there: bool, has_more: bool, length: u32, left: u32| {
            let length = if has_more { 2 * length } else { length };
            if is_there {
                4 * length.min(left) as usize
            } else {
                0
            }
        };
        let is_above = row > self.rows.start.shr(y);
        let is_left = column > self.columns.start.shr(x);
        Near {
            above: count(is_above, has_more_above, across, columns - column),
            left: count(is_left, has_more_left, down, rows - row),
        }
    }

    /// Predicts the samples of a transform, whose place is in units of 4 samples of the plane.
    pub(super) fn predict(
        &mut self,
        block: &Block,
        (plane, size): (usize, TransformSize),
        start: (u32, u32),
        softens: Option<bool>,
    ) {
        let at = Place::new(start, size.units());
        let palette = block.palettes[plane.min(1)];
        if palette.count > 0 {
            self.paint(block, palette, plane, &at);
            return;
        }
        let near = self.near((plane, size), start);
        let bits = self.frame.sequence.bits;
        let picture = &self.state.picture;
        let around = Around::new(picture.stored(plane), bits.into(), at, near);
        let mut area = self.state.area(plane, bits, &at);
        match block.chroma.filter(|_| plane > 0) {
            Some(chroma) => around.predict(&mut area, chroma.mode, chroma.angle, softens),
            None => match block.filter {
                Some(filter) => around.filter(&mut area, filter),
                None => around.predict(&mut area, block.mode, block.angle, softens),
            },
        }
        let share = block.chroma.filter(|chroma| chroma.mode == Mode::Luma);
        if let Some(chroma) = share.filter(|_| plane > 0) {
            self.add_contrast(chroma.shares[plane - 1], plane, &at);
        }
    }

    /// Takes the samples from a palette.
    fn paint(&mut self, block: &Block, palette: Palette, plane: usize, at: &Place) {
        let (x, y) = halvings(self.frame.sequence.layout, plane);
        // The colors of the last plane come right after those of the one before.
        let palette = Palette {
            start: palette.start + u32::from(palette.count) * u32::from(plane == 2),
            ..palette
        };
        let mut colors = [S::default(); 8];
        for (to, &color) in colors.iter_mut().zip(self.state.blocks.palette(palette)) {
            *to = S::of(color.into());
        }
        let row = at.row - 4 * block.row.shr(y) as usize;
        let column = at.column - 4 * block.column.shr(x) as usize;
        let indexes = &self.indexes[plane.min(1)];
        let mut area = self.state.area(plane, self.frame.sequence.bits, at);
        for (row, samples) in (row..).zip(area.rows()) {
            for (column, sample) in (column..).zip(samples) {
                *sample = colors[usize::from(indexes.get(row, column)) % colors.len()];
            }
        }
    }

    /// Adds to samples of color how brightness differs from its mean there, multiplied with `share` eighths
    /// (section 7.11.5).
    fn add_contrast(&mut self, share: i8, plane: usize, at: &Place) {
        let (x, y) = halvings(self.frame.sequence.layout, plane);
        let (width, height) = (at.width, at.height);
        let brightness = self.state.picture.stored(0);
        // What is beyond the last transform of brightness is the same as its last samples.
        let (last_row, last_column) = (
            self.bright.0 - 1_usize.shl(y),
            self.bright.1 - 1_usize.shl(x),
        );
        let mut all = [0_i32; MOST_SIDE * MOST_SIDE];
        for (row, values) in (at.row..).zip(all.chunks_exact_mut(width).take(height)) {
            let row = row.shl(y).min(last_row);
            let rows = [row, row + usize::from(y)].map(|row| brightness.row(row));
            for (column, value) in (at.column..).zip(values) {
                let column = column.shl(x).min(last_column);
                // Where a direction isn't halved, the same samples count twice, so that the sum is always eight of them.
                let columns = [column, column + usize::from(x)];
                let sum = |row: &[S]| {
                    columns
                        .map(|column| row[column].value())
                        .iter()
                        .sum::<i32>()
                };
                *value = 2 * (sum(rows[0]) + sum(rows[1]));
            }
        }
        let all = &all[..width * height];
        let count = all.len();
        let sum: i32 = all.iter().sum();
        let mean = (sum + (1_i32.shl(count.ilog2())).shr(1_u32)).shr(count.ilog2());

        let mut area = self.state.area(plane, self.frame.sequence.bits, at);
        let most = area.most();
        for (row, values) in area.rows().zip(all.chunks_exact(width)) {
            for (sample, value) in row.iter_mut().zip(values) {
                let more = i32::from(share) * (value - mean);
                // Halves are rounded away from 0.
                let more = (more.abs() + 32).shr(6_u32) * more.signum();
                *sample = S::of((sample.value() + more).clamp(0, most));
            }
        }
    }
}
