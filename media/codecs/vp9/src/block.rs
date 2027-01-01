//! Superblock partitions, prediction modes and residuals (sections 6.4 and 9.3).

use alloc::vec::Vec;
use media_picture::{Frame as Samples, Picture, Sample};

use crate::adapt::{self, Observed, tree};
use crate::boolean::Boolean;
use crate::coefficients::{Scales, Tokens};
use crate::decoder::Budget;
use crate::inverse::Transform;
use crate::motion::{Motion, Saved, Search, Vector};
use crate::probabilities::Probabilities;
use crate::references::Neighbors;
use crate::tables::{CHROMA, LUMA, PARTITION};
use crate::{Coding, Error, Filter, Frame, FrameKind, TransformMode};

/// State at each 8 by 8 position, for subsequent blocks and the loop filter.
#[derive(Clone, Copy, Default)]
pub(super) struct Cell {
    /// Width and height of the prediction block in luma samples, including sub-blocks.
    pub(super) size: [u8; 2],

    /// Transform size starting at 4 by 4.
    pub(super) tx: u8,

    /// Which set of adjustments applies to the block.
    pub(super) segment: u8,

    /// No residual for this block.
    pub(super) skip: bool,

    /// Luma mode of each of the four 4 by 4 sub-blocks. Larger blocks repeat one mode.
    pub(super) luma: [u8; 4],

    /// Whether this segment ID used temporal prediction.
    predicted: bool,

    /// Logical references in prediction order. Zero denotes intra or an unused second list.
    pub(super) refs: [u8; 2],

    /// Motion per list and 4 by 4 sub-block.
    pub(super) vectors: [[Vector; 4]; 2],

    /// Interpolation for motion compensation, absent for intra blocks.
    pub(super) filter: Option<Filter>,

    /// Intra mode used for both chroma planes.
    chroma: u8,
}

impl Cell {
    /// Full prediction region in one plane. Group sub-blocks before subsampling.
    pub(super) fn dimensions(self, sx: usize, sy: usize) -> (usize, usize) {
        (
            usize::from(self.size[0].max(8)) / sx,
            usize::from(self.size[1].max(8)) / sy,
        )
    }

    /// The largest square transform that fits, capped by the luma transform.
    pub(super) fn transform(self, width: usize, height: usize) -> usize {
        usize::from(self.tx).min((width.min(height) / 4).ilog2() as usize)
    }
}

/// Description of the frame in 8 by 8 cells, padded to whole 64 by 64 superblocks.
pub(super) struct Grid {
    /// Logical columns including a possible partial cell.
    pub(super) cols: usize,

    /// Logical rows including a possible partial cell.
    pub(super) rows: usize,

    /// Distance between successive rows in storage.
    pub(super) stride: usize,

    /// Prediction and filter settings for each cell.
    pub(super) cells: Vec<Cell>,
}

impl Grid {
    pub(super) fn new(frame: &Frame<'_>, budget: &mut Budget) -> Result<Self, Error> {
        let format = frame.image.format;
        let cols = format.width.div_ceil(8) as usize;
        let rows = format.height.div_ceil(8) as usize;
        let stride = cols.next_multiple_of(8);
        let cells = budget.buffer(stride * rows.next_multiple_of(8))?;
        Ok(Self {
            cols,
            rows,
            stride,
            cells,
        })
    }

    pub(super) fn at(&self, x: usize, y: usize) -> Cell {
        self.cells[y * self.stride + x]
    }

    fn put(&mut self, x: usize, y: usize, cell: Cell) {
        let (w, h) = cell.dimensions(1, 1);
        for row in y..y + h / 8 {
            let first = row * self.stride + x;
            self.cells[first..][..w / 8].fill(cell);
        }
    }
}

/// One plane under reconstruction. The stride includes superblock padding, while the
/// dimensions stop at the last (possibly partial) 8 by 8 luma cell.
pub(super) struct Plane<'a, S> {
    /// All stored samples, including padding.
    pub(super) samples: &'a mut [S],

    /// Samples per stored row.
    pub(super) stride: usize,

    /// Reconstruction width.
    pub(super) width: usize,

    /// Reconstruction height.
    pub(super) height: usize,

    /// Leftmost sample in this tile column.
    pub(super) start: usize,

    /// Number of significant bits in a sample.
    pub(super) depth: u8,
}

/// A frame in progress. Tile rows share the upper contexts. Each tile column starts
/// without a left neighbor, even if a preceding column has already been reconstructed.
pub(super) struct Blocks<'a, S> {
    /// Header and coded tile bytes.
    pub(super) header: &'a Frame<'a>,

    /// Decisions of the compressed header.
    pub(super) coding: Coding,

    /// Probability values for these tiles.
    pub(super) probabilities: &'a Probabilities,

    /// Counts collected before adaptation.
    pub(super) observed: &'a mut Observed,

    /// Picture references before any refresh by this frame.
    pub(super) slots: &'a [Option<Picture>; 8],

    /// Motion of the preceding frame in raster order, or empty if unavailable.
    pub(super) previous: &'a [Saved],

    /// Previous segmentation map, or empty when all IDs are zero.
    pub(super) segments: &'a [u8],

    /// Samples already reconstructed.
    pub(super) output: &'a mut Samples<S>,

    /// Modes already decoded.
    pub(super) grid: &'a mut Grid,

    /// Dequantization multipliers for each segment.
    pub(super) scales: Scales,

    /// Above nonzero contexts per plane, one byte per four samples.
    pub(super) above: [Vec<u8>; 3],

    /// Left nonzero contexts for this superblock row.
    pub(super) left: [[u8; 16]; 3],

    /// Current tile's left edge in 8 by 8 units.
    pub(super) start: usize,

    /// First column beyond the tile, for motion candidate searches.
    pub(super) end: usize,
}

impl<S: Sample> Blocks<'_, S> {
    pub(super) fn read(&mut self) -> Result<(), Error> {
        for tile in self.header.tiles.clone() {
            let mut b = Boolean::new(tile.data)?;
            self.start = tile.columns.start as usize;
            self.end = (tile.columns.end as usize).min(self.grid.cols);
            for row in tile.rows.step_by(8) {
                self.left = [[0; 16]; 3];
                for col in tile.columns.clone().step_by(8) {
                    self.partition(&mut b, col as usize, row as usize, 8)?;
                }
            }
            b.finish()?;
        }
        Ok(())
    }

    /// The adjacent cells carry exactly the partition size needed along each axis.
    /// A block narrower than this square sets the corresponding partition context bit.
    fn partition(
        &mut self,
        b: &mut Boolean<'_>,
        x: usize,
        y: usize,
        units: usize,
    ) -> Result<(), Error> {
        if x >= self.grid.cols || y >= self.grid.rows {
            return Ok(());
        }
        let side = u8::try_from(8 * units).expect("at most a superblock");
        let above = y != 0 && (x..x + units).any(|col| self.grid.at(col, y - 1).size[0] < side);
        let left =
            x > self.start && (y..y + units).any(|row| self.grid.at(x - 1, row).size[1] < side);
        let ctx = units.ilog2() as usize * 4 + 2 * usize::from(left) + usize::from(above);
        let half = units / 2;
        let rows = y + half < self.grid.rows;
        let cols = x + half < self.grid.cols;
        let inter = matches!(self.header.kind, FrameKind::Inter(_));
        let p = if inter {
            self.probabilities.partition[ctx]
        } else {
            PARTITION[ctx]
        };
        let split = match (rows, cols) {
            (true, true) => chain(b, &p)?,
            (false, true) if !b.read(p[1])? => 1,
            (true, false) if !b.read(p[2])? => 2,
            _ => 3,
        };

        // At the right and bottom edges the input tree is shorter, but adaptation
        // uses all branches leading to the decoded partition.
        if inter {
            for (i, count) in self.observed.partition[ctx]
                .iter_mut()
                .enumerate()
                .take(usize::from(split) + 1)
            {
                count.record(i < usize::from(split));
            }
        }
        let width = if split & 2 != 0 { side / 2 } else { side };
        let height = if split & 1 != 0 { side / 2 } else { side };
        if units == 1 || split == 0 {
            return self.block(b, x, y, [width, height]);
        }
        if split == 3 {
            for row in [y, y + half] {
                for col in [x, x + half] {
                    self.partition(b, col, row, half)?;
                }
            }
        } else {
            self.block(b, x, y, [width, height])?;
            if split == 1 && rows {
                self.block(b, x, y + half, [width, height])?;
            }
            if split == 2 && cols {
                self.block(b, x + half, y, [width, height])?;
            }
        }
        Ok(())
    }

    fn block(
        &mut self,
        b: &mut Boolean<'_>,
        x: usize,
        y: usize,
        size: [u8; 2],
    ) -> Result<(), Error> {
        let above = (y > 0).then(|| self.grid.at(x, y - 1));
        let left = (x > self.start).then(|| self.grid.at(x - 1, y));
        let (segment, predicted) = self.segment(b, [x, y], size, above, left)?;
        let map = &self.header.segmentation;
        let settings = map.segments[usize::from(segment)];
        let forced = map.is_enabled && settings.is_skipped;
        let reference = settings.reference.filter(|_| map.is_enabled);
        let ctx =
            usize::from(above.is_some_and(|c| c.skip)) + usize::from(left.is_some_and(|c| c.skip));
        let skip = forced || self.observed.skip[ctx].read(b, self.probabilities.skip[ctx])?;
        let neighbors = Neighbors::new(above, left);
        let inter = match self.header.kind {
            FrameKind::Inter(inter) => {
                let ctx = neighbors.is_inter();
                let used = match reference {
                    Some(id) => id != 0,
                    None => {
                        self.observed.is_inter[ctx].read(b, self.probabilities.is_inter[ctx])?
                    }
                };
                used.then_some(inter)
            }
            _ => None,
        };
        let tx = self.transform(b, size, above, left, inter.is_none() || !skip)?;
        let mut cell = Cell {
            size,
            tx,
            segment,
            skip,
            predicted,
            ..Cell::default()
        };
        if let Some(inter) = inter {
            cell.refs = match reference {
                Some(id) => [id, 0],
                None => neighbors.read(
                    b,
                    inter,
                    self.coding.references.expect("inter frame"),
                    self.probabilities,
                    self.observed,
                )?,
            };
            let previous = self.previous.get(y * self.grid.cols + x).copied();
            let search = Search::new(
                self.grid,
                [x, y],
                size,
                self.start..self.end,
                previous,
                inter,
            );
            Motion {
                p: self.probabilities,
                counts: self.observed,
            }
            .read(b, &mut cell, &search, forced, filter_context(above, left))?;
        } else if matches!(self.header.kind, FrameKind::Inter(_)) {
            let group = ((size[0].min(size[1]) / 4).ilog2() as usize).min(3);
            cell.luma = modes(size, Cell::default(), Cell::default(), |_, _| {
                tree(
                    b,
                    &TREE,
                    &self.probabilities.luma[group],
                    &mut self.observed.luma[group],
                )
            })?;
            let ctx = usize::from(cell.luma[3]);
            cell.chroma = tree(
                b,
                &TREE,
                &self.probabilities.chroma[ctx],
                &mut self.observed.chroma[ctx],
            )?;
        } else {
            cell.luma = modes(
                size,
                above.unwrap_or_default(),
                left.unwrap_or_default(),
                |a, l| mode(b, &LUMA[a][l]),
            )?;
            cell.chroma = mode(b, &CHROMA[usize::from(cell.luma[3])])?;
        }

        let mut nonzero = false;
        for plane in 0..3 {
            nonzero |= self.residual(b, x, y, plane, cell)?;
        }
        if inter.is_some() && !size.contains(&4) && !nonzero {
            cell.skip = true;
        }
        self.grid.put(x, y, cell);
        Ok(())
    }

    /// The previous map is at cell resolution, even when this frame uses larger blocks.
    fn segment(
        &self,
        b: &mut Boolean<'_>,
        position: [usize; 2],
        size: [u8; 2],
        above: Option<Cell>,
        left: Option<Cell>,
    ) -> Result<(u8, bool), Error> {
        let map = self.header.segmentation;
        if !map.is_enabled {
            return Ok((0, false));
        }
        let inter = matches!(self.header.kind, FrameKind::Inter(_));
        let predicted = if let Some(p) = map.prediction.filter(|_| inter) {
            let ctx = usize::from(above.is_some_and(|c| c.predicted))
                + usize::from(left.is_some_and(|c| c.predicted));
            b.read(p[ctx])?
        } else {
            false
        };
        if !predicted && let Some(tree) = map.tree {
            return Ok((segment_id(b, tree)?, false));
        }
        if !inter || self.segments.is_empty() {
            return Ok((0, predicted));
        }
        let [x, y] = position;
        let width = usize::from(size[0].max(8)) / 8;
        let height = usize::from(size[1].max(8)) / 8;
        let mut id = 7;
        for row in y..(y + height).min(self.grid.rows) {
            for col in x..(x + width).min(self.grid.cols) {
                id = id.min(self.segments[row * self.grid.cols + col]);
            }
        }
        Ok((id, predicted))
    }

    fn transform(
        &mut self,
        b: &mut Boolean<'_>,
        size: [u8; 2],
        above: Option<Cell>,
        left: Option<Cell>,
        select: bool,
    ) -> Result<u8, Error> {
        let limit = size[0].min(size[1]).min(32);
        let max = (limit / 4).ilog2().to_le_bytes()[0];
        if !select || max == 0 || self.coding.transforms != TransformMode::Select {
            return Ok(max.min(self.coding.transforms.last().to_le_bytes()[0]));
        }
        let value = |c: Cell| if c.skip { max } else { c.tx };
        let a = above.or(left).map_or(max, value);
        let l = left.or(above).map_or(max, value);
        let ctx = usize::from(a + l > max);
        let n = usize::from(max);
        adapt::chain(
            b,
            &self.probabilities.tx[n][ctx][..n],
            &mut self.observed.tx[n][ctx],
        )
    }

    fn residual(
        &mut self,
        b: &mut Boolean<'_>,
        col: usize,
        row: usize,
        index: usize,
        cell: Cell,
    ) -> Result<bool, Error> {
        let format = self.header.image.format;
        let (sx, sy) = format.layout.step(index);
        let (sx, sy) = (sx as usize, sy as usize);
        let (width, height) = cell.dimensions(sx, sy);
        if width > 2 * height || height > 2 * width {
            return Err(Error::Value("chroma block size"));
        }
        let tx = cell.transform(width, height);
        let side = 4 << tx;
        let stored = self.output.stored_mut(index);
        let mut plane = Plane {
            stride: stored.stride(),
            samples: stored.into_samples(),
            width: 8 * self.grid.cols / sx,
            height: 8 * self.grid.rows / sy,
            start: 8 * self.start / sx,
            depth: format.luma_bits,
        };
        let inter = cell.refs[0] != 0;
        if inter {
            plane.inter(self.header, self.slots, [col, row], index, cell)?;
        }
        let color = usize::from(index > 0);
        let mut tokens = Tokens {
            probabilities: &self.probabilities.coefficient[tx][color][usize::from(inter)],
            counts: &mut self.observed.coefficient[tx][color][usize::from(inter)],
            factors: self.scales.factors[usize::from(cell.segment)][color],
            depth: format.luma_bits,
        };
        let mut number = 0;
        let mut any = false;
        for dy in (0..height).step_by(side) {
            let y = 8 * row / sy + dy;
            for dx in (0..width).step_by(side) {
                let x = 8 * col / sx + dx;
                let up = &mut self.above[index][x / 4..][..side / 4];
                let left = &mut self.left[index][(y / 4) % 16..][..side / 4];
                let mut nonzero = false;
                if x < plane.width && y < plane.height {
                    let mode = if inter {
                        0
                    } else if index != 0 {
                        cell.chroma
                    } else if cell.size.contains(&4) {
                        cell.luma[number]
                    } else {
                        cell.luma[3]
                    };
                    if !inter {
                        plane.predict(x, y, side, mode, dx + side < width);
                    }
                    if !cell.skip {
                        let start =
                            usize::from(up[..((plane.width - x) / 4).min(side / 4)].contains(&1))
                                + usize::from(
                                    left[..((plane.height - y) / 4).min(side / 4)].contains(&1),
                                );
                        let lossless = self.header.quantizer.is_lossless();
                        let transform =
                            Transform::new(tx, if lossless || index > 0 { 0 } else { mode });
                        let mut data = [0; 1024];
                        let data = &mut data[..side * side];
                        nonzero = tokens.read(b, transform, start, data)?;
                        if nonzero {
                            any = true;
                            transform.inverse(data, lossless, plane.depth)?;
                            plane.add(x, y, side, data);
                        }
                    }
                }
                up.fill(u8::from(nonzero));
                left.fill(u8::from(nonzero));
                number += 1;
            }
        }
        Ok(any)
    }
}

impl<S: Sample> Plane<'_, S> {
    fn add(&mut self, x: usize, y: usize, side: usize, data: &[i64]) {
        for (i, row) in data.chunks_exact(side).enumerate() {
            let start = (y + i) * self.stride + x;
            for (sample, &delta) in self.samples[start..][..side].iter_mut().zip(row) {
                let value = (i64::from((*sample).into()) + delta).clamp(0, (1 << self.depth) - 1);
                *sample = S::try_from(u16::try_from(value).expect("sample in range"))
                    .expect("sample depth");
            }
        }
    }
}

/// Two different known filters are as uninformative as no neighbors.
fn filter_context(above: Option<Cell>, left: Option<Cell>) -> usize {
    let value = |cell: Option<Cell>| cell.and_then(|c| c.filter).map_or(3, |f| f as usize);
    match (value(above), value(left)) {
        (3, f) | (f, 3) => f,
        (a, l) if a == l => a,
        _ => 3,
    }
}

/// A linear tree. Each one advances to the next branch.
fn chain(b: &mut Boolean<'_>, row: &[u8]) -> Result<u8, Error> {
    let mut n = 0;
    for &p in row {
        if !b.read(p)? {
            break;
        }
        n += 1;
    }
    Ok(n)
}

/// Segment IDs use a balanced tree with nodes numbered breadth first.
fn segment_id(b: &mut Boolean<'_>, tree: [u8; 7]) -> Result<u8, Error> {
    let mut n = 1_u8;
    for _ in 0..3 {
        n = 2 * n + u8::from(b.read(tree[usize::from(n - 1)])?);
    }
    Ok(n - 8)
}

/// Intra-only luma probabilities depend on the modes immediately above and left.
/// In an inter frame the same traversal uses one size-dependent table throughout.
fn modes(
    size: [u8; 2],
    above: Cell,
    left: Cell,
    mut read: impl FnMut(usize, usize) -> Result<u8, Error>,
) -> Result<[u8; 4], Error> {
    let dx = usize::from(size[0].min(8) / 4);
    let dy = usize::from(size[1].min(8) / 4);
    let mut modes = [0; 4];
    for y in (0..2).step_by(dy) {
        for x in (0..2).step_by(dx) {
            let a = if y == 0 { above.luma[2 + x] } else { modes[x] };
            let l = if x == 0 {
                left.luma[1 + 2 * y]
            } else {
                modes[2 * y]
            };
            let m = read(usize::from(a), usize::from(l))?;
            for j in y..y + dy {
                modes[2 * j + x..][..dx].fill(m);
            }
        }
    }
    Ok(modes)
}

/// Section 9.3.1 intra mode tree. Zero and negative entries give the final mode.
const TREE: [[i8; 2]; 9] = [
    [0, 1],
    [-9, 2],
    [-1, 3],
    [4, 6],
    [-2, 5],
    [-4, -5],
    [-3, 7],
    [-8, 8],
    [-6, -7],
];

fn mode(b: &mut Boolean<'_>, p: &[u8; 9]) -> Result<u8, Error> {
    let mut node = 0;
    loop {
        let next = TREE[node][usize::from(b.read(p[node])?)];
        if next <= 0 {
            return Ok(next.unsigned_abs());
        }
        node = usize::from(next.cast_unsigned());
    }
}
