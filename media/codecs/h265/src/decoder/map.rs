//! Block metadata retained for prediction and in-loop filtering.

use alloc::vec::Vec;

use super::Block;
use super::sao::Sao;
use crate::{Error, Resolved};

/// A 4×4 region of the luma grid. The smallest intra prediction and
/// transform blocks can each be one quarter of a minimum coding block.
#[derive(Clone, Copy, Default)]
pub(super) struct Cell {
    /// Base-two logarithm of the coding block side.
    pub(super) coding: u8,

    /// Base-two logarithm of the luma transform side.
    pub(super) transform: u8,

    /// Luma prediction direction, with DC for PCM.
    pub(super) mode: u8,

    /// Bit per reconstructed plane.
    pub(super) ready: u8,

    /// Quantizer before the bit depth offset.
    pub(super) qp: i8,

    /// Whether loop filters must preserve the original samples.
    pub(super) protected: bool,
}

/// Data shared across one coding tree block.
#[derive(Clone, Copy, Default)]
pub(super) struct Ctb {
    /// First tile scan address of this slice, including dependent segments.
    pub(super) slice: u32,

    /// First raster address of the tile.
    pub(super) tile: u32,

    /// Whether filtering across the slice boundary is allowed.
    pub(super) across: bool,

    /// Deblocking offsets for beta and tC, in units of two.
    pub(super) deblock: Option<[i8; 2]>,

    /// Sample adaptive offsets, with merge already resolved.
    pub(super) sao: [Sao; 3],
}

impl Ctb {
    pub(super) fn same(self, other: Self) -> bool {
        self.slice == other.slice && self.tile == other.tile
    }
}

/// One picture in raster order. Only complete 4×4 cells are stored,
/// including those outside the conformance window.
pub(super) struct Map {
    /// Number of cells in a row.
    width: usize,

    /// Coding and prediction information at 4×4 resolution.
    cells: Vec<Cell>,

    /// Number of coding trees in a row.
    pub(super) columns: usize,

    /// Base-two logarithm of the coding tree size.
    pub(super) log: u8,

    /// Parameters of each tree.
    pub(super) trees: Vec<Ctb>,
}

impl Map {
    pub(super) fn new(sets: &Resolved<'_>, most: u64) -> Result<Self, Error> {
        let s = sets.sequence;
        let count = u64::from(s.width / 4) * u64::from(s.height / 4);
        let ctbs = sets.grid.ctbs();
        let bytes = count * size_of::<Cell>() as u64 + u64::from(ctbs) * size_of::<Ctb>() as u64;
        if bytes > most {
            return Err(Error::Limit("block storage"));
        }
        let count = usize::try_from(count).map_err(|_| Error::Allocation)?;
        Ok(Self {
            width: s.width as usize / 4,
            cells: allocate(count)?,
            columns: sets.grid.width() as usize,
            log: s.blocks.ctb,
            trees: allocate(ctbs as usize)?,
        })
    }

    pub(super) fn bytes(&self) -> u64 {
        self.cells.len() as u64 * size_of::<Cell>() as u64
            + self.trees.len() as u64 * size_of::<Ctb>() as u64
    }

    pub(super) fn tree(&self, x: usize, y: usize) -> &Ctb {
        &self.trees[(y >> self.log) * self.columns + (x >> self.log)]
    }

    pub(super) fn cell(&self, x: usize, y: usize) -> Cell {
        self.cells[(y >> 2) * self.width + (x >> 2)]
    }

    /// Left and above use the same availability rules for coding depth
    /// and mode selection. An undecoded cell is never a predictor.
    pub(super) fn neighbors(&self, area: Block) -> [Option<Cell>; 2] {
        let Block { x, y, .. } = area;
        let origin = self.tree(x, y);
        [(x.wrapping_sub(1), y), (x, y.wrapping_sub(1))].map(|(nx, ny)| {
            if nx == usize::MAX || ny == usize::MAX || !origin.same(*self.tree(nx, ny)) {
                return None;
            }
            let cell = self.cell(nx, ny);
            (cell.coding != 0).then_some(cell)
        })
    }

    pub(super) fn update(&mut self, area: Block, change: impl FnMut(&mut Cell)) {
        self.rectangle(area.x, area.y, area.side(), area.side(), change);
    }

    pub(super) fn rectangle(
        &mut self,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
        mut change: impl FnMut(&mut Cell),
    ) {
        let first = (y >> 2) * self.width + (x >> 2);
        for j in 0..(h >> 2) {
            let start = first + j * self.width;
            for cell in &mut self.cells[start..start + (w >> 2)] {
                change(cell);
            }
        }
    }
}

pub(super) fn allocate<T: Default + Clone>(len: usize) -> Result<Vec<T>, Error> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(len)
        .map_err(|_| Error::Allocation)?;
    values.resize(len, T::default());
    Ok(values)
}
