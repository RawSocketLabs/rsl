//! Intra prediction modes (8.4.2 and 8.4.3) and samples (8.4.4.2).

use media_picture::{Frame, Layout, Sample};

use super::map::Map;
use super::{Block, Cabac, Transform};
use crate::{Error, SequenceSet};

/// Prediction directions for one partition of a coding unit.
#[derive(Clone, Copy, Default)]
pub(super) struct Modes {
    /// Luma direction from 0 (planar) to 34.
    pub(super) luma: u8,

    /// Chroma direction after layout-specific remapping.
    pub(super) chroma: u8,

    /// Whether chroma inherits its mode from luma.
    pub(super) derived: bool,
}

impl Cabac<'_, '_> {
    pub(super) fn modes(
        &mut self,
        area: Block,
        split: bool,
        layout: Layout,
        map: &mut Map,
    ) -> Result<[Modes; 4], Error> {
        let parts = if split { area.quarters() } else { [area; 4] };
        let count = if split { 4 } else { 1 };
        let mut probable = [false; 4];
        let mut modes = [Modes::default(); 4];
        for flag in &mut probable[..count] {
            *flag = self.bins.bin(&mut self.ctx.most_probable)?;
        }
        for i in 0..count {
            let part = parts[i];
            let [left, above] = map.neighbors(part);
            let a = left.map_or(1, |cell| cell.mode);
            let b = if part.y.is_multiple_of(1 << map.log) {
                1
            } else {
                above.map_or(1, |cell| cell.mode)
            };
            let mut choices = candidates(a, b);
            let direction = if probable[i] {
                let index = if self.bins.bypass()? {
                    1 + usize::from(self.bins.bypass()?)
                } else {
                    0
                };
                choices[index]
            } else {
                choices.sort_unstable();
                let mut mode = self.bins.bits(5)?.to_le_bytes()[0];
                for omit in choices {
                    mode += u8::from(mode >= omit);
                }
                mode
            };
            modes[i].luma = direction;
            map.update(part, |cell| cell.mode = direction);
        }
        if layout != Layout::Gray {
            let separate = layout == Layout::Yuv444;
            for mode in &mut modes[..if separate { count } else { 1 }] {
                mode.derived = !self.bins.bin(&mut self.ctx.chroma_mode)?;
                let choice = if mode.derived {
                    4
                } else {
                    self.bins.bits(2)? as usize
                };
                mode.chroma = chroma(mode.luma, choice, layout);
            }
            if !separate {
                let first = modes[0];
                for mode in &mut modes[1..count] {
                    mode.chroma = first.chroma;
                    mode.derived = first.derived;
                }
            }
        }
        Ok(modes)
    }
}

fn candidates(a: u8, b: u8) -> [u8; 3] {
    if a == b {
        if a < 2 {
            [0, 1, 26]
        } else {
            [a, 2 + (a + 29) % 32, 2 + (a - 1) % 32]
        }
    } else {
        let third = if a != 0 && b != 0 {
            0
        } else if a != 1 && b != 1 {
            1
        } else {
            26
        };
        [a, b, third]
    }
}

fn chroma(luma: u8, choice: usize, layout: Layout) -> u8 {
    const YUV422: [u8; 35] = [
        0, 1, 2, 2, 2, 2, 3, 5, 7, 8, 10, 12, 13, 15, 17, 18, 19, 20, 21, 22, 23, 23, 24, 24, 25,
        25, 26, 27, 27, 28, 28, 29, 29, 30, 31,
    ];
    let mut mode = [0, 26, 10, 1, luma][choice];
    if choice != 4 && mode == luma {
        mode = 34;
    }
    if layout == Layout::Yuv422 {
        YUV422[usize::from(mode)]
    } else {
        mode
    }
}

/// The corner is at 64. Samples extend leftward in memory down the
/// left edge and rightward across the top, in substitution order.
struct Edge([i32; 129]);

impl Edge {
    fn gather<S: Sample>(block: Transform, frame: &Frame<S>, map: &Map, depth: u8) -> Self {
        let Block { x, y, .. } = block.area;
        let n = block.area.side();
        let c = block.component;
        let plane = frame.stored(c);
        let (sx, sy) = frame.format().layout.step(c);
        let (sx, sy) = (sx as usize, sy as usize);
        let current = map.tree(x * sx, y * sy);
        let mut edge = [0; 129];
        let mut first = None;
        let mut last = 1 << (depth - 1);
        for (i, v) in edge
            .iter_mut()
            .enumerate()
            .take(65 + 2 * n)
            .skip(64 - 2 * n)
        {
            let nx = x.wrapping_sub(1).wrapping_add(i.saturating_sub(64));
            let ny = y.wrapping_sub(1).wrapping_add(64usize.saturating_sub(i));
            if nx < plane.width()
                && ny < plane.height()
                && current.same(*map.tree(nx * sx, ny * sy))
                && map.cell(nx * sx, ny * sy).ready & (1 << c) != 0
                && (!map.constrained || map.motion(nx * sx, ny * sy) == [None; 2])
            {
                last = i32::from(Into::<u16>::into(plane.samples()[ny * plane.stride() + nx]));
                first.get_or_insert(i);
            }
            *v = last;
        }
        if let Some(i) = first {
            let value = edge[i];
            edge[64 - 2 * n..i].fill(value);
        }
        Self(edge)
    }

    fn smooth(&mut self, n: usize, mode: u8, strong: bool, depth: u8) {
        let distance = mode.abs_diff(10).min(mode.abs_diff(26));
        let threshold = match n {
            8 => 7,
            16 => 1,
            32 => 0,
            _ => return,
        };
        if mode == 1 || distance <= threshold {
            return;
        }
        let p = &mut self.0;
        let limit = 1 << (depth - 5);
        if strong
            && n == 32
            && (p[64] + p[0] - 2 * p[32]).abs() < limit
            && (p[64] + p[128] - 2 * p[96]).abs() < limit
        {
            for k in 1u8..64 {
                let i = usize::from(k);
                let w = i32::from(k);
                p[64 - i] = ((64 - w) * p[64] + w * p[0] + 32) >> 6;
                p[64 + i] = ((64 - w) * p[64] + w * p[128] + 32) >> 6;
            }
        } else {
            let mut left = p[64 - 2 * n];
            for i in 65 - 2 * n..64 + 2 * n {
                let current = p[i];
                p[i] = (left + 2 * current + p[i + 1] + 2) >> 2;
                left = current;
            }
        }
    }

    fn planar(&self, area: Block, out: &mut [i32]) {
        let n = area.side();
        let size = 1i32 << area.log;
        let p = &self.0;
        for y in 0..n {
            let row = i32::from(y.to_le_bytes()[0]) + 1;
            for x in 0..n {
                let col = i32::from(x.to_le_bytes()[0]) + 1;
                out[y * n + x] = ((size - col) * p[63 - y]
                    + col * p[65 + n]
                    + (size - row) * p[65 + x]
                    + row * p[63 - n]
                    + size)
                    >> (area.log + 1);
            }
        }
    }

    fn dc(&self, area: Block, filter: bool, out: &mut [i32]) {
        let n = area.side();
        let p = &self.0;
        let sum = p[64 - n..64].iter().sum::<i32>() + p[65..65 + n].iter().sum::<i32>();
        let dc = (sum + (1 << area.log)) >> (area.log + 1);
        out[..n * n].fill(dc);
        if filter {
            out[0] = (p[63] + 2 * dc + p[65] + 2) >> 2;
            for i in 1..n {
                out[i] = (p[65 + i] + 3 * dc + 2) >> 2;
                out[i * n] = (p[63 - i] + 3 * dc + 2) >> 2;
            }
        }
    }

    /// Transposing a horizontal mode lets both directions interpolate
    /// from the same reference line. Angles are in 1/32-sample units.
    fn angular(&mut self, n: usize, mode: u8, filter: bool, depth: u8, out: &mut [i32]) {
        const ANGLES: [i32; 9] = [0, 2, 5, 9, 13, 17, 21, 26, 32];
        const INVERSE: [usize; 9] = [0, 4096, 1638, 910, 630, 482, 390, 315, 256];
        let vertical = mode >= 18;
        let delta = if vertical {
            i32::from(mode) - 26
        } else {
            10 - i32::from(mode)
        };
        let k = delta.unsigned_abs() as usize;
        let angle = ANGLES[k] * delta.signum();
        let p = &mut self.0;
        if !vertical {
            p.reverse();
        }
        if angle < 0 {
            let end = (n * angle.unsigned_abs() as usize).div_ceil(32);
            // The source is always at least as far from the corner as i.
            for i in 1..end {
                let source = (i * INVERSE[k] + 128) >> 8;
                p[64 - i] = p[64 - source];
            }
        }
        for line in 0..n {
            let displaced = (i32::from(line.to_le_bytes()[0]) + 1) * angle;
            let first = (65 + (displaced >> 5)).cast_unsigned() as usize;
            let f = displaced & 31;
            for pos in 0..n {
                let at = if vertical {
                    line * n + pos
                } else {
                    pos * n + line
                };
                out[at] = if f == 0 {
                    p[first + pos]
                } else {
                    ((32 - f) * p[first + pos] + f * p[first + pos + 1] + 16) >> 5
                };
            }
            if filter && angle == 0 {
                let at = if vertical { line * n } else { line };
                out[at] = (p[65] + ((p[63 - line] - p[64]) >> 1)).clamp(0, (1 << depth) - 1);
            }
        }
    }
}

impl Transform {
    pub(super) fn intra<S: Sample>(
        self,
        sequence: &SequenceSet,
        frame: &Frame<S>,
        map: &Map,
        out: &mut [i32],
    ) {
        let depth = self.depth(sequence);
        let mode = self.mode.expect("intra direction");
        let n = self.area.side();
        let luma = self.component == 0;
        let mut edge = Edge::gather(self, frame, map, depth);
        if (luma || sequence.layout == Layout::Yuv444)
            && !sequence.range.is_some_and(|r| r.intra_smoothing_disabled)
        {
            edge.smooth(n, mode, luma && sequence.strong_intra_smoothing, depth);
        }
        let filter = luma && n < 32;
        match mode {
            0 => edge.planar(self.area, out),
            1 => edge.dc(self.area, filter, out),
            _ => {
                let lossless = self.bypass && sequence.range.is_some_and(|r| r.implicit_rdpcm);
                edge.angular(n, mode, filter && !lossless, depth, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighbors_select_distinct_modes_even_at_the_angular_wrap() {
        assert_eq!(candidates(2, 2), [2, 33, 3]);
        assert_eq!(candidates(34, 34), [34, 33, 3]);
        assert_eq!(candidates(1, 0), [1, 0, 26]);
        for a in 0..=34 {
            for b in 0..=34 {
                let [x, y, z] = candidates(a, b);
                assert!(x != y && x != z && y != z && x.max(y).max(z) <= 34);
            }
        }
        assert_eq!(chroma(26, 1, Layout::Yuv422), 31);
        assert_eq!(chroma(26, 4, Layout::Yuv422), 26);
    }

    #[test]
    fn all_directions_reproduce_flat_references() {
        let mut out = [0; 1024];
        for log in 2..=5 {
            let n = 1usize << log;
            for mode in 2..=34 {
                let mut edge = Edge([1023; 129]);
                edge.angular(n, mode, n < 32, 10, &mut out);
                assert!(out[..n * n].iter().all(|&v| v == 1023));
            }
        }
    }
}
