//! Inter blocks: how reference pictures are selected, displaced and mixed (sections 5.11.23 to 5.11.33).

use alloc::vec::Vec;

use super::around::{Around, Place};
use super::block::{Block, Mode, Prediction};
use super::info::Near;
use super::interpolate::{Region, Rounding, is_scaled, round};
use super::mask::{Mix, distance};
use super::motion::{Blend, Motion, NONE, Selection};
use super::size::BlockSize;
use super::tables::WEDGE_BITS;
use super::warp::Warp;
use super::{Pixel, Tile, buffer};
use crate::{Error, Filter, Frame, Inter, MotionKind};

/// Predictions of a single block, reused for every plane and every block in a frame.
#[derive(Debug)]
pub(super) struct Predictions {
    /// Samples from the first reference, reused for overlap prediction.
    pub(super) first: Vec<i32>,

    /// Samples from the second reference when pairs are allowed.
    second: Vec<i32>,

    /// Weights for all color planes, at luma resolution.
    mask: Vec<u8>,
}

impl Predictions {
    pub(super) fn new(frame: &Frame, left: &mut u64) -> Result<Self, Error> {
        let side = if frame.sequence.has_large_blocks {
            128
        } else {
            64
        };
        let count = if frame.inter.is_some() {
            side * side
        } else {
            0
        };
        let pairs = frame
            .inter
            .as_ref()
            .is_some_and(|inter| inter.has_pairs || inter.skip_pair.is_some());
        let masked = frame.sequence.has_masked_compound || frame.sequence.has_inter_intra;
        Ok(Self {
            first: buffer(count, 0, left)?,
            second: buffer(if pairs { count } else { 0 }, 0, left)?,
            mask: buffer(if masked { count } else { 0 }, 0, left)?,
        })
    }
}

/// What is needed only while samples are predicted for this block.
#[derive(Clone, Copy, Debug)]
pub(super) struct Compensation {
    /// Which sample weights to use.
    mix: Mix,

    /// A prediction from this picture can be mixed with one from another.
    intra: Option<Mode>,

    /// Whether to mix predictions from the blocks above and to the left.
    overlap: bool,

    /// Valid local or global transformations. A small color plane can still use translation.
    warps: [Option<Warp>; 2],
}

impl Near {
    /// How a pair was combined in both neighbors (`comp_group_idx`, `compound_idx`).
    fn mixing(&self, group: bool) -> usize {
        let one = |block: &Block| {
            let m = block.motion();
            if m.is_pair() {
                usize::from(if group {
                    m.blend == Blend::Mask
                } else {
                    m.blend != Blend::Distance
                })
            } else if m.references[0] == 7 {
                if group { 3 } else { 1 }
            } else {
                0
            }
        };
        self.above
            .iter()
            .chain(&self.left)
            .map(one)
            .sum::<usize>()
            .min(5)
    }

    /// A matching neighbor suggests its interpolation filter unless the other disagrees.
    fn filter_context(&self, motion: &Motion, direction: usize) -> usize {
        let which = |neighbor: Block| {
            let other = neighbor.motion();
            other
                .references
                .contains(&motion.references[0])
                .then_some(other.filters[direction])
        };
        let kind = match (self.above.and_then(which), self.left.and_then(which)) {
            (Some(a), Some(b)) if a != b => 3,
            (Some(f), _) | (_, Some(f)) => f as usize,
            (None, None) => 3,
        };
        8 * direction + 4 * usize::from(motion.is_pair()) + kind
    }
}

impl<S: Pixel> Tile<'_, S> {
    /// Reads all prediction parameters for this block (`inter_block_mode_info`).
    pub(super) fn read_motion(
        &mut self,
        inter: &Inter,
        block: &mut Block,
        near: &Near,
    ) -> Result<Compensation, Error> {
        let references = self.read_references(inter, block, near);
        if self.is_camera && references != [1, NONE] {
            return Err(Error::Value("camera tile reference"));
        }
        let mut motion = self.vectors(block, inter, references)?;
        let size = block.size as usize;
        let mut result = Compensation {
            mix: Mix::Single,
            intra: None,
            overlap: false,
            warps: [None; 2],
        };
        if !block.skip_mode
            && self.frame.sequence.has_inter_intra
            && !motion.is_pair()
            && (BlockSize::B8x8 as usize..=BlockSize::B32x32 as usize).contains(&size)
        {
            let index = block.size.group() - 1;
            let cdfs = &mut self.cdfs.inter;
            if self.symbols.is(&mut cdfs.intra[index]) {
                let modes = [Mode::Dc, Mode::Vertical, Mode::Horizontal, Mode::Smooth];
                let mode = modes[self.symbols.next(&mut cdfs.intra_mode[index])];
                result.intra = Some(mode);
                result.mix = if self.symbols.is(&mut cdfs.intra_wedge[size]) {
                    Mix::Wedge(self.symbols.next(&mut cdfs.wedge[size]), false)
                } else {
                    Mix::Intra(mode)
                };
                motion.references[1] = 0;
            }
        }
        let global = motion.selection == Selection::Global;
        let kind = |r: u8| inter.motion[usize::from(r - 1)].kind;
        let large = block.size.group() != 0;
        let mut local = false;
        if !block.skip_mode
            && inter.has_motion_modes
            && large
            && motion.references[1] == NONE
            && (!global
                || self.frame.has_integer_motion
                || kind(references[0]) <= MotionKind::Shift)
            && self.overlaps(block)
        {
            let kept = self.state.references.frames[usize::from(references[0] - 1)]
                .as_ref()
                .ok_or(Error::NoReference)?;
            if inter.has_warped_motion
                && !self.frame.has_integer_motion
                && !is_scaled(&self.frame.size, &kept.frame.size)
                && let Some(points) = self.warp_points(block, &motion)
            {
                match self.symbols.next(&mut self.cdfs.inter.motion[size]) {
                    1 => result.overlap = true,
                    2 => {
                        local = true;
                        result.warps[0] = points.fit();
                    }
                    _ => {}
                }
            } else {
                result.overlap = self.symbols.is(&mut self.cdfs.inter.overlap[size]);
            }
        }
        if large && global && !self.frame.has_integer_motion {
            for (i, r) in references.into_iter().enumerate() {
                if r != NONE && kind(r) > MotionKind::Shift {
                    let index = usize::from(r - 1);
                    let kept = self.state.references.frames[index]
                        .as_ref()
                        .ok_or(Error::NoReference)?;
                    if !is_scaled(&self.frame.size, &kept.frame.size) {
                        result.warps[i] = Warp::new(inter.motion[index].params.map(i64::from));
                    }
                }
            }
        }
        if motion.is_pair() {
            result.mix = self.pair_mix(inter, block, near, &mut motion);
        }
        let shift = references
            .into_iter()
            .any(|r| r != NONE && kind(r) == MotionKind::Shift);
        if let Some(filter) = inter.filter {
            motion.filters = [filter; 2];
        } else if !block.skip_mode && !local && (!large || !global || shift) {
            let filters = [Filter::Normal, Filter::Smooth, Filter::Sharp];
            for dir in 0..=usize::from(self.frame.sequence.has_dual_filter) {
                let context = near.filter_context(&motion, dir);
                let symbol = self.symbols.next(&mut self.cdfs.inter.filter[context]);
                motion.filters[dir] = filters[symbol];
            }
            if !self.frame.sequence.has_dual_filter {
                motion.filters[1] = motion.filters[0];
            }
        }
        block.prediction = Prediction::Motion(motion);
        Ok(result)
    }

    /// Weights of a block with two references (`read_compound_type`).
    fn pair_mix(&mut self, inter: &Inter, block: &Block, near: &Near, motion: &mut Motion) -> Mix {
        let cdfs = &mut self.cdfs.inter;
        let sequence = &self.frame.sequence;
        if !block.skip_mode
            && sequence.has_masked_compound
            && self.symbols.is(&mut cdfs.mask[near.mixing(true)])
        {
            motion.blend = Blend::Mask;
            let size = block.size as usize;
            if WEDGE_BITS[size] == 0 || self.symbols.is(&mut cdfs.difference[size]) {
                return Mix::Difference(self.symbols.flag());
            }
            return Mix::Wedge(
                self.symbols.next(&mut cdfs.wedge[size]),
                self.symbols.flag(),
            );
        }
        if !block.skip_mode && sequence.has_distance_weights {
            let distances = motion.references.map(|r| {
                let hint = inter.references[usize::from(r - 1)].order_hint;
                sequence.distance(hint, self.frame.order_hint).abs()
            });
            let context = 3 * usize::from(distances[0] == distances[1]) + near.mixing(false);
            if !self.symbols.is(&mut cdfs.average[context]) {
                motion.blend = Blend::Distance;
                return Mix::Weighted(distance(distances));
            }
        }
        Mix::Weighted([8, 8])
    }

    /// Whether motion can be borrowed along either edge, checked at 8x8 intervals.
    fn overlaps(&self, block: &Block) -> bool {
        let (width, height) = block.size.units();
        let blocks = &self.state.blocks;
        let columns = block.column..(block.column + width).min(blocks.columns);
        let rows = block.row..(block.row + height).min(blocks.rows);
        (block.row > self.rows.start
            && columns
                .step_by(2)
                .any(|x| blocks.get(block.row - 1, x | 1).is_inter()))
            || (block.column > self.columns.start
                && rows
                    .step_by(2)
                    .any(|y| blocks.get(y | 1, block.column - 1).is_inter()))
    }

    /// Small luma blocks can share a color block. Each predicts its share unless any uses intra prediction.
    pub(super) fn compensate(
        &mut self,
        block: &Block,
        compensation: &Compensation,
    ) -> Result<(), Error> {
        let sequence = &self.frame.sequence;
        let layout = sequence.layout;
        let (width, height) = block.size.units();
        for plane in 0..if self.has_color(block) { 3 } else { 1 } {
            let size = block
                .size
                .in_plane(layout, plane)
                .ok_or(Error::Value("partition"))?;
            let (dx, dy) = layout.step(plane);
            let start = (block.row / dy, block.column / dx);
            let area = Place::new(start, size.units());
            if let Some(mode) = compensation.intra {
                let near = self.near((plane, size.transform()), start);
                let pixels = self.state.picture.stored(plane);
                let around = Around::new(pixels, sequence.bits.into(), area, near);
                around.predict(
                    &mut self.state.area(plane, sequence.bits, &area),
                    mode,
                    0,
                    None,
                );
            }
            let mut top = start.0 * dy;
            let mut left = start.1 * dx;
            let mut across = (4 * width / dx) as usize;
            let mut down = (4 * height / dy) as usize;
            let shared = across < area.width || down < area.height;
            if shared
                && (top..=block.row)
                    .any(|r| (left..=block.column).any(|c| !self.state.blocks.get(r, c).is_inter()))
            {
                top = block.row;
                left = block.column;
                across = area.width;
                down = area.height;
            }
            for (r, y) in (top..).zip((0..area.height).step_by(down)) {
                for (c, x) in (left..).zip((0..area.width).step_by(across)) {
                    let motion = self.state.blocks.get(r, c).motion();
                    let rounding = Rounding::new(sequence.bits, motion.is_pair());
                    let at = Place {
                        row: area.row + y,
                        column: area.column + x,
                        width: across,
                        height: down,
                    };
                    self.predict_motion(
                        Region {
                            plane,
                            at,
                            rounding,
                        },
                        motion,
                        compensation,
                    )?;
                }
            }
            if compensation.overlap {
                self.overlap(block, plane, size, area)?;
            }
        }
        Ok(())
    }

    /// Samples the visible rectangle of each reference and combines the predictions before adding residuals.
    fn predict_motion(
        &mut self,
        region: Region,
        motion: Motion,
        compensation: &Compensation,
    ) -> Result<(), Error> {
        let Region {
            plane,
            at,
            rounding,
        } = region;
        let sequence = &self.frame.sequence;
        let refs = &mut self.state.references;
        let Predictions {
            first,
            second,
            mask,
        } = &mut self.state.predictions;
        for (i, r) in motion.references.into_iter().enumerate() {
            if r == NONE || r == 0 {
                break;
            }
            let kept = refs.frames[usize::from(r - 1)]
                .as_ref()
                .ok_or(Error::NoReference)?;
            refs.is_damaged |= kept.is_damaged;
            let samples = S::plane(&kept.picture, plane).ok_or(Error::NoReference)?;
            let output = if i == 0 { &mut *first } else { &mut *second };
            if at.width >= 8
                && at.height >= 8
                && let Some(warp) = compensation.warps[i]
            {
                warp.predict(region, sequence.layout.step(plane), samples, output);
                continue;
            }
            region.translate(
                self.frame,
                &kept.frame.size,
                samples,
                motion,
                motion.vectors[i],
                output,
            );
        }
        let mix = compensation.mix;
        let (dx, dy) = sequence.layout.step(plane);
        let step = (dx as usize, dy as usize);
        let size = (at.width, at.height);
        if plane == 0 {
            mix.prepare(
                mask,
                size,
                first,
                second,
                u32::from(sequence.bits - 8) + rounding.after,
            );
        }
        let most = (1_i32 << sequence.bits) - 1;
        let plane = self.state.picture.stored_mut(plane);
        let stride = plane.stride();
        let samples = plane.into_samples();
        for y in 0..at.height {
            let start = (at.row + y) * stride + at.column;
            let row = &mut samples[start..][..at.width];
            for (x, sample) in row.iter_mut().enumerate() {
                let index = y * at.width + x;
                let a = first[index];
                let value = match mix {
                    Mix::Single => a,
                    Mix::Weighted([w, v]) => round(w * a + v * second[index], 4 + rounding.after),
                    _ => {
                        let m = mix.weight(mask, size, step, x, y);
                        if compensation.intra.is_some() {
                            round(m * sample.value() + (64 - m) * a.clamp(0, most), 6)
                        } else {
                            round(m * a + (64 - m) * second[index], 6 + rounding.after)
                        }
                    }
                };
                *sample = S::of(value.clamp(0, most));
            }
        }
        Ok(())
    }
}
