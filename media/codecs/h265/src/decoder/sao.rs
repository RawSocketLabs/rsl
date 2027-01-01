//! Sample adaptive offset parameters (7.3.8.3).

use super::Cabac;
use super::map::{Map, allocate};
use super::tree::sample;
use crate::{Error, Resolved, Slice};
use media_picture::{Frame, Sample};

/// Classification of an unfiltered sample.
#[derive(Clone, Copy, Default)]
pub(super) enum Class {
    /// No correction for this plane.
    #[default]
    Off,

    /// Four consecutive bands, modulo 32.
    Band(u8),

    /// Horizontal, vertical, or one of two diagonals.
    Edge(u8),
}

/// Offsets in the units of the reconstructed samples, after scaling.
#[derive(Clone, Copy, Default)]
pub(super) struct Sao {
    /// Which samples receive corrections.
    pub(super) class: Class,

    /// Four signed corrections.
    pub(super) offsets: [i16; 4],
}

impl Cabac<'_, '_> {
    pub(super) fn sao(
        &mut self,
        sets: &Resolved<'_>,
        slice: &Slice,
        map: &Map,
        rs: usize,
    ) -> Result<[Sao; 3], Error> {
        let mut result = [Sao::default(); 3];
        if !slice.sao.contains(&true) {
            return Ok(result);
        }
        let current = map.trees[rs];
        if !rs.is_multiple_of(map.columns)
            && current.same(map.trees[rs - 1])
            && self.bins.bin(&mut self.ctx.sao_merge)?
        {
            return Ok(map.trees[rs - 1].sao);
        }
        if rs >= map.columns
            && current.same(map.trees[rs - map.columns])
            && self.bins.bin(&mut self.ctx.sao_merge)?
        {
            return Ok(map.trees[rs - map.columns].sao);
        }
        let mut class = Class::Off;
        for (c, params) in result
            .iter_mut()
            .enumerate()
            .take(sets.sequence.layout.planes())
        {
            let plane = c.min(1);
            if !slice.sao[plane] {
                continue;
            }
            if c != 2 {
                class = if !self.bins.bin(&mut self.ctx.sao_type)? {
                    Class::Off
                } else if self.bins.bypass()? {
                    Class::Edge(0)
                } else {
                    Class::Band(0)
                };
            }
            if matches!(class, Class::Off) {
                continue;
            }
            let depth = if c == 0 {
                sets.sequence.luma_bits
            } else {
                sets.sequence.chroma_bits
            };
            let max = (1 << (depth.min(10) - 5)) - 1;
            for v in &mut params.offsets {
                while *v < max && self.bins.bypass()? {
                    *v += 1;
                }
            }
            match class {
                Class::Band(_) => {
                    for v in &mut params.offsets {
                        if *v != 0 && self.bins.bypass()? {
                            *v = -*v;
                        }
                    }
                    class = Class::Band(self.bins.bits(5)?.to_le_bytes()[0]);
                }
                Class::Edge(_) => {
                    params.offsets[2] = -params.offsets[2];
                    params.offsets[3] = -params.offsets[3];
                    if c != 2 {
                        class = Class::Edge(self.bins.bits(2)?.to_le_bytes()[0]);
                    }
                }
                Class::Off => unreachable!(),
            }
            let shift = sets
                .picture
                .range
                .as_ref()
                .map_or(0, |r| r.sao_shift[plane]);
            params.offsets = params.offsets.map(|v| v << shift);
            params.class = class;
        }
        Ok(result)
    }
}

/// Apply corrections to deblocked samples (8.7.3). Keep the original
/// current and previous rows. The next row is still untouched in the frame.
pub(super) fn apply<S: Sample>(
    frame: &mut Frame<S>,
    sets: &Resolved<'_>,
    map: &Map,
) -> Result<(), Error> {
    let sequence = sets.sequence;
    if !sequence.sao_enabled {
        return Ok(());
    }
    let width = sequence.width as usize;
    let mut rows = allocate::<S>(2 * width)?;
    for c in 0..sequence.layout.planes() {
        if map
            .trees
            .iter()
            .all(|t| matches!(t.sao[c].class, Class::Off))
        {
            continue;
        }
        let (sx, sy) = sequence.layout.step(c);
        let (sx, sy) = (sx as usize, sy as usize);
        let plane_width = width / sx;
        let plane_height = sequence.height as usize / sy;
        let tree_width = (1 << map.log) / sx;
        let depth = frame.format().bits(c);
        let plane = frame.stored_mut(c);
        let stride = plane.stride();
        let samples = plane.into_samples();
        let (mut previous, mut original) = rows.split_at_mut(width);
        for y in 0..plane_height {
            let (line, following) = samples[y * stride..].split_at_mut(plane_width);
            original[..plane_width].copy_from_slice(line);
            for left in (0..plane_width).step_by(tree_width) {
                let here = map.tree(left * sx, y * sy);
                let sao = here.sao[c];
                if matches!(sao.class, Class::Off) {
                    continue;
                }
                let neighbor = |x: usize, dy: isize| -> Option<i32> {
                    let ny = y.wrapping_add_signed(dy);
                    if x >= plane_width || ny >= plane_height {
                        return None;
                    }
                    let other = map.tree(x * sx, ny * sy);
                    if (here.tile != other.tile && !sets.picture.filter_across_tiles)
                        || (here.slice > other.slice && !here.across)
                        || (other.slice > here.slice && !other.across)
                    {
                        return None;
                    }
                    let raw = match dy {
                        -1 => previous[x],
                        0 => original[x],
                        _ => following[stride - plane_width + x],
                    };
                    Some(i32::from(Into::<u16>::into(raw)))
                };
                for x in left..(left + tree_width).min(plane_width) {
                    if map.cell(x * sx, y * sy).protected {
                        continue;
                    }
                    let value = i32::from(Into::<u16>::into(original[x]));
                    let index = match sao.class {
                        Class::Off => unreachable!(),
                        Class::Band(start) => {
                            let band = ((value >> (depth - 5)) - i32::from(start)) & 31;
                            if band >= 4 {
                                continue;
                            }
                            band.cast_unsigned() as usize
                        }
                        Class::Edge(direction) => {
                            let (dx, dy) =
                                [(-1, 0), (0, -1), (-1, -1), (1, -1)][usize::from(direction)];
                            let Some(a) = neighbor(x.wrapping_add_signed(dx), dy) else {
                                continue;
                            };
                            let Some(b) = neighbor(x.wrapping_add_signed(-dx), -dy) else {
                                continue;
                            };
                            match (value - a).signum() + (value - b).signum() {
                                -2 => 0,
                                -1 => 1,
                                0 => continue,
                                1 => 2,
                                _ => 3,
                            }
                        }
                    };
                    let corrected =
                        (value + i32::from(sao.offsets[index])).clamp(0, (1 << depth) - 1);
                    line[x] = sample(corrected.cast_unsigned());
                }
            }
            core::mem::swap(&mut previous, &mut original);
        }
    }
    Ok(())
}
