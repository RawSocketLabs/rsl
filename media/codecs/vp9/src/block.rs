//! Superblock partitions, prediction modes and residuals (sections 6.4 and 9.3).

use alloc::vec::Vec;
use media_picture::{Frame as Samples, Sample};

use crate::adapt::Observed;
use crate::boolean::Boolean;
use crate::coefficients::{Scales, Tokens};
use crate::decoder::Budget;
use crate::inverse::Transform;
use crate::probabilities::Probabilities;
use crate::tables::{CHROMA, LUMA, PARTITION};
use crate::{Coding, Error, Frame, TransformMode};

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
    luma: [u8; 4],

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
}

impl<S: Sample> Blocks<'_, S> {
    pub(super) fn read(&mut self) -> Result<(), Error> {
        for tile in self.header.tiles.clone() {
            let mut b = Boolean::new(tile.data)?;
            self.start = tile.columns.start as usize;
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
        let p = PARTITION[ctx];
        let split = match (rows, cols) {
            (true, true) => chain(b, &p)?,
            (false, true) if !b.read(p[1])? => 1,
            (true, false) if !b.read(p[2])? => 2,
            _ => 3,
        };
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
        let map = &self.header.segmentation;
        let segment = if let Some(tree) = map.tree {
            segment_id(b, tree)?
        } else {
            0
        };
        let forced = map.is_enabled && map.segments[usize::from(segment)].is_skipped;
        let ctx =
            usize::from(above.is_some_and(|c| c.skip)) + usize::from(left.is_some_and(|c| c.skip));
        let skip = forced || b.read(self.probabilities.skip[ctx])?;
        let tx = self.transform(b, size, above, left)?;
        let luma = modes(b, size, above.unwrap_or_default(), left.unwrap_or_default())?;
        let chroma = mode(b, &CHROMA[usize::from(luma[3])])?;
        let cell = Cell {
            size,
            tx,
            segment,
            skip,
            luma,
            chroma,
        };
        for plane in 0..3 {
            self.residual(b, x, y, plane, cell)?;
        }
        self.grid.put(x, y, cell);
        Ok(())
    }

    fn transform(
        &self,
        b: &mut Boolean<'_>,
        size: [u8; 2],
        above: Option<Cell>,
        left: Option<Cell>,
    ) -> Result<u8, Error> {
        let limit = size[0].min(size[1]).min(32);
        let max = (limit / 4).ilog2().to_le_bytes()[0];
        if max == 0 || self.coding.transforms != TransformMode::Select {
            return Ok(max.min(self.coding.transforms.last().to_le_bytes()[0]));
        }
        let value = |c: Cell| if c.skip { max } else { c.tx };
        let a = above.or(left).map_or(max, value);
        let l = left.or(above).map_or(max, value);
        let row = &self.probabilities.tx[usize::from(max)][usize::from(a + l > max)];
        chain(b, &row[..usize::from(max)])
    }

    fn residual(
        &mut self,
        b: &mut Boolean<'_>,
        col: usize,
        row: usize,
        index: usize,
        cell: Cell,
    ) -> Result<(), Error> {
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
        let color = usize::from(index > 0);
        let mut tokens = Tokens {
            probabilities: &self.probabilities.coefficient[tx][color][0],
            counts: &mut self.observed.coefficient[tx][color][0],
            factors: self.scales.factors[usize::from(cell.segment)][color],
            depth: format.luma_bits,
        };
        let mut number = 0;
        for dy in (0..height).step_by(side) {
            let y = 8 * row / sy + dy;
            for dx in (0..width).step_by(side) {
                let x = 8 * col / sx + dx;
                let up = &mut self.above[index][x / 4..][..side / 4];
                let left = &mut self.left[index][(y / 4) % 16..][..side / 4];
                let mut nonzero = false;
                if x < plane.width && y < plane.height {
                    let mode = if index != 0 {
                        cell.chroma
                    } else if cell.size.contains(&4) {
                        cell.luma[number]
                    } else {
                        cell.luma[3]
                    };
                    plane.predict(x, y, side, mode, dx + side < width);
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
        Ok(())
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
fn modes(b: &mut Boolean<'_>, size: [u8; 2], above: Cell, left: Cell) -> Result<[u8; 4], Error> {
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
            let m = mode(b, &LUMA[usize::from(a)][usize::from(l)])?;
            for j in y..y + dy {
                modes[2 * j + x..][..dx].fill(m);
            }
        }
    }
    Ok(modes)
}

/// Section 9.3.1 intra mode tree. Zero and negative entries give the final mode.
fn mode(b: &mut Boolean<'_>, p: &[u8; 9]) -> Result<u8, Error> {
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
    let mut node = 0;
    loop {
        let next = TREE[node][usize::from(b.read(p[node])?)];
        if next <= 0 {
            return Ok(next.unsigned_abs());
        }
        node = usize::from(next.cast_unsigned());
    }
}
