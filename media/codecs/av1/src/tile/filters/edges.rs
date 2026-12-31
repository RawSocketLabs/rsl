//! Smooths the edges between transforms (section 7.14).

use core::array;
use core::ops::{Shl, Shr};

use media_picture::Frame as Canvas;

use crate::tile::Pixel;
use crate::tile::block::{Block, Blocks};
use crate::tile::motion::Selection;
use crate::tile::size::{TransformSize, halvings};
use crate::{Frame, Segment, Transforms};

/// Which edges are smoothed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edges {
    /// Those between neighbors next to each other.
    Vertical,

    /// Those between neighbors above each other.
    Horizontal,
}

/// What still counts as smooth at an edge, in steps of a sample. Everything beyond that is taken for a part of the picture.
#[derive(Clone, Copy, Debug)]
struct Limits {
    /// The largest difference between neighbors on the same side (`limit`).
    side: i32,

    /// The same across the edge (`blimit`).
    edge: i32,

    /// The largest difference between the two samples nearest to the edge for which both are changed (`thresh`).
    contrast: i32,

    /// The largest difference in an area that is as good as flat.
    flat: i32,

    /// How many bits a sample has.
    bits: u32,
}

/// Smooths the edges of a frame.
pub(super) struct Smoother<'a> {
    /// Filter settings and plane layout.
    frame: &'a Frame,

    /// Prediction and transform boundaries of the decoded picture.
    blocks: &'a Blocks,

    /// Per-segment adjustments to the filter levels.
    segments: [Segment; 8],

    /// The limits for each level.
    limits: [Limits; 64],
}

impl Limits {
    /// Those for a level from 1 to 63.
    fn new(level: i32, sharpness: u8, bits: u8) -> Self {
        let sharpness = i32::from(sharpness);
        let side = match sharpness {
            0 => level,
            1..=4 => (level / 2).min(9 - sharpness),
            _ => (level / 4).min(9 - sharpness),
        };
        let side = side.max(1);
        let scale = bits - 8;
        Self {
            side: side.shl(scale),
            edge: (2 * (level + 2) + side).shl(scale),
            contrast: (level / 16).shl(scale),
            flat: 1_i32.shl(scale),
            bits: bits.into(),
        }
    }
}

impl<'a> Smoother<'a> {
    pub(super) fn new(frame: &'a Frame, blocks: &'a Blocks) -> Self {
        let (sharpness, bits) = (frame.loop_filter.sharpness, frame.sequence.bits);
        let limits =
            array::from_fn(|level| Limits::new(i32::from(level.to_le_bytes()[0]), sharpness, bits));
        Self {
            frame,
            blocks,
            segments: frame.segments(),
            limits,
        }
    }

    /// Smooths all planes: first all vertical edges of each, and then the horizontal ones.
    pub(super) fn smooth<S: Pixel>(&self, picture: &mut Canvas<S>) {
        let filter = &self.frame.loop_filter;
        for plane in 0..self.frame.sequence.layout.planes() {
            if plane == 0 || filter.color_levels[plane - 1] != 0 {
                self.smooth_plane(picture, plane, Edges::Vertical);
                self.smooth_plane(picture, plane, Edges::Horizontal);
            }
        }
    }

    /// How strongly the edges of a block are smoothed: 0 to 63. `kind` is 0 for vertical and 1 for horizontal edges of
    /// brightness, and 2 and 3 are the color planes.
    fn level(&self, block: &Block, kind: usize) -> usize {
        let filter = &self.frame.loop_filter;
        let [vertical, horizontal] = filter.levels;
        let [u, v] = filter.color_levels;
        let is_multi = self
            .frame
            .filter_change
            .is_some_and(|change| change.is_multi);
        let change = block.filter_changes[if is_multi { kind } else { 0 }];
        let level = i32::from([vertical, horizontal, u, v][kind]) + i32::from(change);
        let mut level = level.clamp(0, 63);
        if let Some(change) = self.segments[usize::from(block.segment)].loop_filter[kind] {
            level = (level + i32::from(change)).clamp(0, 63);
        }
        if filter.has_changes {
            let motion = block.motion();
            let reference = usize::from(motion.references[0]);
            let mut change = i32::from(filter.reference_changes[reference]);
            if reference != 0 {
                let mode = usize::from(motion.selection != Selection::Global);
                change += i32::from(filter.mode_changes[mode]);
            }
            level = (level + change.shl(level.shr(5_u32))).clamp(0, 63);
        }
        usize::try_from(level).unwrap_or_default()
    }

    /// Smooths the edges of one plane.
    fn smooth_plane<S: Pixel>(&self, picture: &mut Canvas<S>, plane: usize, edges: Edges) {
        let layout = self.frame.sequence.layout;
        let (x, y) = halvings(layout, plane);
        let kind = match (plane, edges) {
            (0, Edges::Vertical) => 0,
            (0, Edges::Horizontal) => 1,
            _ => plane + 1,
        };
        let transform = |block: &Block, row, column| {
            let is_lossless = self.frame.is_lossless[usize::from(block.segment)];
            if plane == 0
                && block.is_inter()
                && !block.is_empty
                && !is_lossless
                && self.frame.transforms == Transforms::Any
            {
                return self.blocks.split_at(row, column);
            }
            block.transform_in(
                plane,
                is_lossless,
                block
                    .size
                    .in_plane(layout, plane)
                    .expect("plane size checked when decoding the block"),
            )
        };
        let across_edge = |size: TransformSize| match edges {
            Edges::Vertical => size.logs().0,
            Edges::Horizontal => size.logs().1,
        };

        let plane = picture.stored_mut(plane);
        let stride = plane.stride();
        let samples = plane.into_samples();
        let (across, along) = match edges {
            Edges::Vertical => (1, stride),
            Edges::Horizontal => (stride, 1),
        };

        // Only what is shown is smoothed. Its last units may be halfway out of it.
        let rows = self.frame.size.height.div_ceil(4).div_ceil(1_u32.shl(y));
        let columns = self
            .frame
            .size
            .coded_width
            .div_ceil(4)
            .div_ceil(1_u32.shl(x));

        // Of small blocks that share their color, the last one knows how it is transformed.
        let block = |row: u32, column: u32| {
            let last = |at: u32, halving: u8| (at + 1).shl(halving) - 1;
            self.blocks.get(last(row, y), last(column, x))
        };
        for row in 0..rows {
            for column in 0..columns {
                let (at, before) = match edges {
                    Edges::Vertical => (column, (row, column.wrapping_sub(1))),
                    Edges::Horizontal => (row, (row.wrapping_sub(1), column)),
                };
                if at == 0 {
                    continue;
                }
                let here = block(row, column);
                let size = across_edge(transform(here, row, column));
                if !at.is_multiple_of(1_u32.shl(size)) {
                    continue;
                }
                let (previous_row, previous_column) = before;
                let before = block(previous_row, previous_column);
                if here.is_empty && here.is_inter() && core::ptr::eq(here, before) {
                    continue;
                }
                let level = match self.level(here, kind) {
                    0 => self.level(before, kind),
                    level => level,
                };
                if level == 0 {
                    continue;
                }
                let limits = &self.limits[level];
                let start = 4 * (row as usize * stride + column as usize);
                let size = size.min(across_edge(transform(
                    before,
                    previous_row,
                    previous_column,
                )));
                for start in (0..4).map(|line| start + line * along) {
                    match (size, kind) {
                        (0, _) => limits.smooth::<_, 2>(samples, start, across),
                        (_, 2..) => limits.smooth::<_, 3>(samples, start, across),
                        (1, _) => limits.smooth::<_, 4>(samples, start, across),
                        _ => limits.smooth::<_, 7>(samples, start, across),
                    }
                }
            }
        }
    }
}

impl Limits {
    /// Smooths a line of samples across an edge, of which up to `N` on each side are looked at. `start` is the first one
    /// after the edge.
    fn smooth<S: Pixel, const N: usize>(&self, samples: &mut [S], start: usize, step: usize) {
        // Both sides from the edge on.
        let before: [i32; N] = array::from_fn(|at| samples[start - (at + 1) * step].value());
        let after: [i32; N] = array::from_fn(|at| samples[start + at * step].value());
        let is_smooth = |side: &[i32; N]| {
            let near = &side[..N.min(4)];
            near.windows(2)
                .all(|pair| pair[0].abs_diff(pair[1]) <= self.side.unsigned_abs())
        };
        let gap = (before[0] - after[0]).abs() * 2 + (before[1] - after[1]).abs() / 2;
        if gap > self.edge || !is_smooth(&before) || !is_smooth(&after) {
            return;
        }

        let is_flat = |side: &[i32]| {
            side.iter()
                .all(|sample| (sample - side[0]).abs() <= self.flat)
        };
        let near = N.min(4);
        let mut put = |at: isize, value: i32| {
            samples[start.wrapping_add_signed(at * step.cast_signed())] = S::of(value);
        };
        if N > 2 && is_flat(&before[..near]) && is_flat(&after[..near]) {
            // How many samples change on each side, how many on each side of one count twice, and what all count together.
            let (change, twice, log) = if N == 7 && is_flat(&before) && is_flat(&after) {
                (6, 1, 4_u32)
            } else if N == 3 {
                (2, 1, 3)
            } else {
                (3, 0, 3)
            };
            let line = |at: i32| {
                let at = at.clamp(-change - 1, change);
                if at < 0 {
                    before[(-at - 1).unsigned_abs() as usize]
                } else {
                    after[at.unsigned_abs() as usize]
                }
            };
            for at in -change..change {
                let all: i32 = (-change..=change).map(|other| line(at + other)).sum();
                let inner: i32 = (-twice..=twice).map(|other| line(at + other)).sum();
                let half = 1_i32.shl(log - 1);
                put(at as isize, (all + inner + half).shr(log));
            }
        } else {
            self.smooth_narrowly([before[1], before[0], after[0], after[1]], put);
        }
    }

    /// Changes one or two samples on each side of an edge. `line` are these, and `put` takes how far one is from the edge.
    fn smooth_narrowly(&self, line: [i32; 4], mut put: impl FnMut(isize, i32)) {
        let half = 1_i32.shl(self.bits - 1);
        let clamp = |value: i32| value.clamp(-half, half - 1);
        let line = line.map(|sample| sample - half);
        let has_contrast =
            (line[0] - line[1]).abs() > self.contrast || (line[3] - line[2]).abs() > self.contrast;
        let outer = if has_contrast {
            clamp(line[0] - line[3])
        } else {
            0
        };
        let change = clamp(outer + 3 * (line[2] - line[1]));
        let down = clamp(change + 4).shr(3_u32);
        let up = clamp(change + 3).shr(3_u32);
        put(0, clamp(line[2] - down) + half);
        put(-1, clamp(line[1] + up) + half);
        if !has_contrast {
            let change = (down + 1).shr(1_u32);
            put(1, clamp(line[3] - change) + half);
            put(-2, clamp(line[0] + change) + half);
        }
    }
}
