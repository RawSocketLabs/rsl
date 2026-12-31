//! What a block says about itself before its values (sections 5.11.5 to 5.11.17 and 5.11.42 to 5.11.45).

use core::array;
use core::iter;
use core::ops::Shl;

use crate::frame::Transforms;
use crate::tile::Tile;
use crate::tile::block::{Block, Chroma, Filter, Intra, Mode, Prediction};
use crate::tile::canvas::Pixel;
use crate::tile::cdfs::Cdf;
use crate::tile::inter::Compensation;
use crate::tile::motion::{Motion, Vector};
use crate::tile::palette;
use crate::tile::size::{BlockSize, TransformSize, halvings};
use crate::tile::symbols::Symbols;
use crate::{Error, Segment};

/// The blocks above and to the left of one, if they are in the same tile.
#[derive(Clone, Copy, Debug)]
pub(super) struct Near {
    pub(super) above: Option<Block>,

    pub(super) left: Option<Block>,
}

impl Near {
    /// For how many of them something is true, which is the context of many symbols.
    pub(super) fn count(&self, is_true: impl Fn(&Block) -> bool) -> usize {
        iter::chain(&self.above, &self.left)
            .filter(|&block| is_true(block))
            .count()
    }
}

/// Reads by how many steps something changes: up to 2 as a symbol, and more as bits.
fn read_change(symbols: &mut Symbols<'_>, cdf: &mut Cdf<4>) -> i32 {
    let mut change = symbols.next(cdf).to_le_bytes()[0].into();
    if change == 3 {
        let count = symbols.bits(3) + 1;
        change = symbols.bits(count).cast_signed() + 1_i32.shl(count) + 1;
    }
    if change != 0 && symbols.flag() {
        -change
    } else {
        change
    }
}

/// Finds a segment by how far it is from the likely one (`neg_deinterleave`). `count` is how many there are.
fn segment_near(likely: u8, distance: u8, count: u8) -> u8 {
    // They come from near to far on both sides, and then all others on the side where there are more.
    // A temporal prediction may come from a map with more active segments. Start at the last one
    // still present. Invalid distances must remain out of range for the caller to reject.
    if likely >= count {
        return (count - 1).wrapping_sub(distance);
    }
    let (below, above) = (likely, count - 1 - likely);
    if distance > 2 * below.min(above) {
        if below < above {
            distance
        } else {
            (count - 1).wrapping_sub(distance)
        }
    } else if distance.is_multiple_of(2) {
        likely - distance / 2
    } else {
        likely + distance.div_ceil(2)
    }
}

impl<S: Pixel> Tile<'_, S> {
    /// What the segment of a block is like.
    pub(super) fn segment(&self, block: &Block) -> &Segment {
        &self.segments.all[usize::from(block.segment)]
    }

    /// Whether a block is coded without any loss (`Lossless`).
    pub(super) fn is_lossless(&self, block: &Block) -> bool {
        self.frame.is_lossless[usize::from(block.segment)]
    }

    /// Reads a block (`decode_block`).
    pub(super) fn read_block(
        &mut self,
        size: BlockSize,
        row: u32,
        column: u32,
    ) -> Result<(), Error> {
        self.symbols.check()?;
        let blocks = &self.state.blocks;
        let near = Near {
            above: (row > self.rows.start).then(|| *blocks.get(row - 1, column)),
            left: (column > self.columns.start).then(|| *blocks.get(row, column - 1)),
        };
        let mut block = Block {
            size,
            row,
            column,
            is_empty: false,
            segment: 0,
            skip_mode: false,
            predicted_segment: false,
            prediction: Prediction::Intra(Intra::default()),
            transform: size.transform(),
            filter_changes: [0; 4],
        };
        let compensation = self.read_info(&mut block, &near)?;
        if let Prediction::Intra(intra) = &block.prediction {
            self.read_indexes(&block, intra);
        }
        self.read_transform(&mut block, &near);
        self.state.blocks.add(block)?;
        if let Some(compensation) = compensation {
            self.compensate(&block, &compensation)?;
        } else if block.is_inter() {
            self.copy_block(&block)?;
        }
        self.read_residual(&block)
    }

    /// The fields common to blocks of independent and predicted frames (`mode_info`).
    fn read_info(&mut self, block: &mut Block, near: &Near) -> Result<Option<Compensation>, Error> {
        if self.segments.are_first {
            self.read_segment(block, near)?;
        }
        let segment = self.segment(block);
        if self
            .frame
            .inter
            .as_ref()
            .is_some_and(|inter| inter.skip_pair.is_some())
            && block.size.group() > 0
            && !segment.is_skipped
            && !segment.is_global
            && segment.reference.is_none()
        {
            let context = near.count(|other| other.skip_mode);
            block.skip_mode = self.symbols.is(&mut self.cdfs.inter.skip[context]);
        }
        block.is_empty =
            block.skip_mode || self.segments.are_first && self.segment(block).is_skipped || {
                let context = near.count(|block| block.is_empty);
                self.symbols.is(&mut self.cdfs.modes.is_empty[context])
            };
        if !self.segments.are_first {
            self.read_segment(block, near)?;
        }
        self.read_filter_strength(block);
        self.read_changes(block);
        block.filter_changes = self.filter_changes;
        if self.frame.has_block_copy && self.symbols.is(&mut self.cdfs.modes.is_copy) {
            block.prediction = Prediction::Motion(Motion {
                vectors: [self.read_copy(block)?, Vector::ZERO],
                ..Motion::INTRA
            });
            return Ok(None);
        }

        if let Some(inter) = &self.frame.inter
            && self.read_is_inter(block, near)
        {
            return self.read_motion(inter, block, near).map(Some);
        }
        let cdf = if self.frame.inter.is_some() {
            &mut self.cdfs.inter.mode[block.size.group()]
        } else {
            let context = |near: Option<Block>| near.map_or(0, |near| near.intra().mode.context());
            &mut self.cdfs.modes.key_mode[context(near.above)][context(near.left)]
        };
        let mode = Mode::ALL[self.symbols.next(cdf)];
        let mut intra = Intra {
            mode,
            angle: self.read_angle(block.size, mode),
            chroma: self.read_chroma(block, mode),
            ..Intra::default()
        };

        let (width, height) = block.size.units();
        let most = u32::from(palette::MOST_SIDE) / 4;
        let can_have_palette = block.size as usize >= BlockSize::B8x8 as usize;
        if can_have_palette && width.max(height) <= most && self.frame.has_screen_content_tools {
            self.read_palettes(block, &mut intra, near.above.as_ref(), near.left.as_ref())?;
        }
        let can_have_filter = self.frame.sequence.has_filter_intra
            && mode == Mode::Dc
            && intra.palettes.get(0).count == 0
            && block.size.longest() <= 3;
        let modes = &mut self.cdfs.modes;
        if can_have_filter && self.symbols.is(&mut modes.has_filter[block.size as usize]) {
            intra.filter = Some(Filter::ALL[self.symbols.next(&mut modes.filter)]);
        }
        block.prediction = Prediction::Intra(intra);
        Ok(None)
    }

    /// Whether motion is used, unless determined by a segment or skip mode (`read_is_inter`).
    fn read_is_inter(&mut self, block: &Block, near: &Near) -> bool {
        let segment = self.segment(block);
        if let Some(reference) = segment.reference {
            return reference != 0;
        }
        if block.skip_mode || segment.is_global {
            return true;
        }
        let context = match (near.above, near.left) {
            (Some(a), Some(b)) if !a.is_inter() && !b.is_inter() => 3,
            (Some(a), Some(b)) => usize::from(!a.is_inter() || !b.is_inter()),
            (Some(a), None) | (None, Some(a)) => 2 * usize::from(!a.is_inter()),
            (None, None) => 0,
        };
        self.symbols.is(&mut self.cdfs.inter.is_inter[context])
    }

    /// Reads to which segment a block belongs (`intra_segment_id`, `inter_segment_id`).
    fn read_segment(&mut self, block: &mut Block, near: &Near) -> Result<(), Error> {
        let Some(last) = self.segments.last else {
            return Ok(());
        };
        if let Some(settings) = self.frame.segmentation {
            if settings.is_temporal && !block.is_empty {
                let context = near.count(|other| other.predicted_segment);
                block.predicted_segment = self.symbols.is(&mut self.cdfs.inter.segment[context]);
            }
            if !settings.updates_map || block.predicted_segment {
                block.segment = self
                    .state
                    .references
                    .segment(block, self.state.blocks.columns);
                return Ok(());
            }
        }
        let above = near.above.map(|above| above.segment);
        let left = near.left.map(|left| left.segment);
        let corner = above.and(left).map(|_| {
            let blocks = &self.state.blocks;
            blocks.get(block.row - 1, block.column - 1).segment
        });
        let likely = match (above, left) {
            (Some(above), Some(_)) if corner == Some(above) => above,
            (above, left) => left.or(above).unwrap_or(0),
        };
        block.segment = likely;
        if !block.is_empty {
            let context = if corner.is_none() {
                0
            } else {
                let is_same = [corner == above, corner == left, above == left];
                match is_same.iter().filter(|&&is_same| is_same).count() {
                    0 => 0,
                    3 => 2,
                    _ => 1,
                }
            };
            let distance = self.symbols.next(&mut self.cdfs.modes.segment[context]);
            block.segment = segment_near(likely, distance.to_le_bytes()[0], last + 1);
            if block.segment > last {
                return Err(Error::Value("segment_id"));
            }
        }
        Ok(())
    }

    /// Reads how strong the directional filter is, if this is the first block with values in its square (`read_cdef`).
    fn read_filter_strength(&mut self, block: &Block) {
        let Some(cdef) = &self.frame.cdef else {
            return;
        };
        let across = self.state.blocks.columns.div_ceil(16);
        let (first_row, first_column) = (block.row / 16, block.column / 16);
        let place = |row, column| (row * across + column) as usize;
        if block.is_empty || self.state.cdef[place(first_row, first_column)].is_some() {
            return;
        }
        let strength = self.symbols.byte(cdef.luma.len().ilog2());
        let (width, height) = block.size.units();
        for row in first_row..(first_row + height.div_ceil(16)) {
            for column in first_column..(first_column + width.div_ceil(16)).min(across) {
                if let Some(square) = self.state.cdef.get_mut(place(row, column)) {
                    *square = Some(strength);
                }
            }
        }
    }

    /// Reads how the quantizer and the loop filter change (`read_delta_qindex` and `read_delta_lf`).
    fn read_changes(&mut self, block: &Block) {
        let frame = self.frame;
        let (Some(scale), true) = (frame.quantizer_change, self.may_change) else {
            return;
        };
        self.may_change = false;
        let is_whole = block.size.logs()
            == if frame.sequence.has_large_blocks {
                (5, 5)
            } else {
                (4, 4)
            };
        if is_whole && block.is_empty {
            return;
        }
        let modes = &mut self.cdfs.modes;
        let change = read_change(&mut self.symbols, &mut modes.quantizer_change);
        if change != 0 {
            let index = i32::from(self.quantizer) + change.shl(scale);
            self.quantizer = u8::try_from(index.clamp(1, 255)).unwrap_or(u8::MAX);
        }

        if let Some(filter) = frame.filter_change {
            let count = match (filter.is_multi, frame.sequence.is_gray()) {
                (false, _) => 1,
                (true, true) => 2,
                (true, false) => 4,
            };
            let strengths = self
                .filter_changes
                .iter_mut()
                .zip(&mut modes.filter_changes);
            for (strength, cdf) in strengths.take(count) {
                let cdf = if filter.is_multi {
                    cdf
                } else {
                    &mut modes.filter_change
                };
                let change = read_change(&mut self.symbols, cdf).shl(filter.shift);
                let changed = (i32::from(*strength) + change).clamp(-63, 63);
                *strength = i8::try_from(changed).unwrap_or_default();
            }
        }
    }

    /// Reads by how much the direction of a mode is turned, if it has one (`intra_angle_info_y`).
    fn read_angle(&mut self, size: BlockSize, mode: Mode) -> i8 {
        let is_large = size as usize >= BlockSize::B8x8 as usize;
        mode.direction()
            .filter(|_| is_large)
            .map_or(0, |direction| {
                let angle = self.symbols.next(&mut self.cdfs.modes.angle[direction]);
                angle.to_le_bytes()[0].cast_signed() - 3
            })
    }

    /// For small blocks sharing their color, only the last has the color information (`HasChroma`).
    pub(super) fn has_color(&self, block: &Block) -> bool {
        let layout = self.frame.sequence.layout;
        let (width, height) = block.size.units();
        let (across, down) = halvings(layout, 1);
        let is_last = |size: u32, half: u8, at: u32| size > 1 || half == 0 || !at.is_multiple_of(2);
        !self.frame.sequence.is_gray()
            && is_last(width, across, block.column)
            && is_last(height, down, block.row)
    }

    /// Reads how color is predicted, if the block has any.
    fn read_chroma(&mut self, block: &Block, luma: Mode) -> Option<Chroma> {
        let layout = self.frame.sequence.layout;
        if !self.has_color(block) {
            return None;
        }

        let can_use_luma = if self.is_lossless(block) {
            block.size.in_plane(layout, 1) == Some(BlockSize::B4x4)
        } else {
            block.size.longest() <= 3
        };
        let (modes, symbols) = (&mut self.cdfs.modes, &mut self.symbols);
        let by = luma as usize;
        let number = if can_use_luma {
            symbols.next(&mut modes.chroma_mode_or_luma[by])
        } else {
            symbols.next(&mut modes.chroma_mode[by])
        };
        let mode = Mode::ALL[number];
        let mut shares = [0; 2];
        if mode == Mode::Luma {
            // Each plane goes with brightness, against it or neither, but not both of them neither.
            let signs = symbols.next(&mut modes.luma_signs) + 1;
            let signs = [signs / 3, signs % 3];
            shares = array::from_fn(|plane| {
                let (sign, other) = (signs[plane], signs[1 - plane]);
                let Some(context) = sign.checked_sub(1) else {
                    return 0;
                };
                let share = symbols.next(&mut modes.luma_share[3 * context + other]);
                let share = share.to_le_bytes()[0].cast_signed() + 1;
                if sign == 1 { -share } else { share }
            });
        }
        Some(Chroma {
            mode,
            angle: self.read_angle(block.size, mode),
            shares,
        })
    }

    /// Reads how large the transforms of a block are (`read_block_tx_size`).
    fn read_transform(&mut self, block: &mut Block, near: &Near) {
        if self.is_lossless(block) {
            block.transform = TransformSize::T4x4;
            return;
        }
        if block.size == BlockSize::B4x4 || self.frame.transforms != Transforms::Any {
            return;
        }
        if block.is_inter() {
            if !block.is_empty {
                let (width, height) = block.size.units();
                let (across, down) = block.transform.units();
                for y in (0..height).step_by(down as usize) {
                    for x in (0..width).step_by(across as usize) {
                        self.read_tree(block, block.row + y, block.column + x, block.transform, 0);
                    }
                }
            }
            return;
        }
        let logs = |block: Block| {
            if block.is_inter() {
                block.size.logs()
            } else {
                block.transform.logs()
            }
        };
        let (width, height) = block.transform.logs();
        let is_wide = near.above.is_some_and(|above| logs(above).0 >= width);
        let is_high = near.left.is_some_and(|left| logs(left).1 >= height);
        let context = usize::from(is_wide) + usize::from(is_high);
        let modes = &mut self.cdfs.modes;
        let depth = match block.size.longest().min(4) {
            1 => self.symbols.next(&mut modes.transform_depth_8[context]),
            longest => {
                let cdfs = &mut modes.transform_depth[usize::from(longest) - 2];
                self.symbols.next(&mut cdfs[context])
            }
        };
        for _ in 0..depth {
            block.transform = block.transform.split();
        }
    }

    /// Reads the leaves of a luma transform tree in coding order (`read_var_tx_size`).
    fn read_tree(&mut self, block: &Block, row: u32, column: u32, size: TransformSize, depth: u8) {
        let blocks = &self.state.blocks;
        if row >= blocks.rows || column >= blocks.columns {
            return;
        }
        if depth < 2 && size != TransformSize::T4x4 {
            let context = self.split_context(block, row, column, size);
            if self.symbols.is(&mut self.cdfs.modes.is_split[context]) {
                let smaller = size.split();
                let (width, height) = size.units();
                let (across, down) = smaller.units();
                for y in (0..height).step_by(down as usize) {
                    for x in (0..width).step_by(across as usize) {
                        self.read_tree(block, row + y, column + x, smaller, depth + 1);
                    }
                }
                return;
            }
        }
        self.state.blocks.set_transform(row, column, size);
    }

    /// Whether each adjacent transform is smaller in the direction of the shared edge (`txfm_split`).
    fn split_context(&self, block: &Block, row: u32, column: u32, size: TransformSize) -> usize {
        let blocks = &self.state.blocks;
        let logs = |y: u32, x: u32| {
            if y < block.row || x < block.column {
                let neighbor = blocks.get(y, x);
                if !neighbor.is_inter() {
                    return neighbor.transform.logs();
                }
                if neighbor.is_empty {
                    return neighbor.size.logs();
                }
            }
            blocks.split_at(y, x).logs()
        };
        let (width, height) = size.logs();
        let above = row > self.rows.start && logs(row - 1, column).0 < width;
        let left = column > self.columns.start && logs(row, column - 1).1 < height;
        let largest = block.size.longest().min(4);
        6 * usize::from(4 - largest)
            + 3 * usize::from(size.longest() != largest)
            + usize::from(above)
            + usize::from(left)
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::segment_near;

    #[test]
    fn segments_come_from_near_to_far() {
        let all = |likely, count| {
            let near = |distance| segment_near(likely, distance, count);
            (0..count).map(near).collect::<Vec<_>>()
        };
        assert_eq!(all(0, 8), [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(all(2, 8), [2, 3, 1, 4, 0, 5, 6, 7]);
        assert_eq!(all(5, 8), [5, 6, 4, 7, 3, 2, 1, 0]);
        assert_eq!(all(7, 8), [7, 6, 5, 4, 3, 2, 1, 0]);
        assert_eq!(all(1, 3), [1, 2, 0]);
        assert_eq!(all(7, 2), [1, 0]);
        assert!(segment_near(7, 2, 2) >= 2);
    }
}
