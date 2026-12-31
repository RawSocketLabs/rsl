//! Tile boundaries and CTB address conversion (section 6.5.1).

use alloc::vec::Vec;

use crate::bits::Bits;
use crate::{Error, SequenceSet};

/// How to divide a picture into rectangular tiles. Dimensions are in
/// coding tree blocks (CTBs). The final sizes depend on the active SPS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tiles {
    /// Divide proportionally, rounding each boundary down.
    Uniform {
        /// Number of columns.
        columns: u8,

        /// Number of rows.
        rows: u8,
    },

    /// Assign sizes and let the last column and row take the remainder.
    Explicit {
        /// Width of each column except the last.
        widths: Vec<u32>,

        /// Height of each row except the last.
        heights: Vec<u32>,
    },
}

/// A picture's tile boundaries in CTBs. Conversion between raster and
/// tile scan addresses needs space only for the row and column boundaries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grid {
    /// Increasing horizontal positions, including 0 and picture width.
    columns: Vec<u32>,

    /// Increasing vertical positions, including 0 and picture height.
    rows: Vec<u32>,

    /// Total CTBs. All raster and tile scan addresses are below this.
    ctbs: u32,
}

impl Tiles {
    // Table A.8 through level 7.2. Level 8.5 has no limit in the standard.
    const MAX_COLUMNS: u8 = 40;
    const MAX_ROWS: u8 = 44;

    pub(crate) fn read(bits: &mut Bits<'_>) -> Result<Self, Error> {
        let columns = bits.ue()? + 1;
        let rows = bits.ue()? + 1;
        if columns > u32::from(Self::MAX_COLUMNS) || rows > u32::from(Self::MAX_ROWS) {
            return Err(Error::Limit("tile dimensions"));
        }
        if columns == 1 && rows == 1 {
            return Err(Error::Value("tiles_enabled_flag"));
        }
        if bits.flag()? {
            Ok(Self::Uniform {
                columns: columns.to_le_bytes()[0],
                rows: rows.to_le_bytes()[0],
            })
        } else {
            let mut sizes = |n| {
                (1..n)
                    .map(|_| bits.ue().map(|v| v + 1))
                    .collect::<Result<Vec<_>, _>>()
            };
            Ok(Self::Explicit {
                widths: sizes(columns)?,
                heights: sizes(rows)?,
            })
        }
    }
}

impl Grid {
    pub(crate) fn new(sequence: &SequenceSet, tiles: Option<&Tiles>) -> Result<Self, Error> {
        let side = 1_u32
            .checked_shl(u32::from(sequence.blocks.ctb))
            .ok_or(Error::Value("CtbLog2SizeY"))?;
        let width = sequence.width.div_ceil(side);
        let height = sequence.height.div_ceil(side);
        let ctbs = width
            .checked_mul(height)
            .ok_or(Error::Limit("coding tree blocks"))?;
        let (columns, rows) = match tiles {
            None => (Self::uniform(width, 1, 1)?, Self::uniform(height, 1, 1)?),
            Some(Tiles::Uniform { columns, rows }) => (
                Self::uniform(width, *columns, Tiles::MAX_COLUMNS)?,
                Self::uniform(height, *rows, Tiles::MAX_ROWS)?,
            ),
            Some(Tiles::Explicit { widths, heights }) => (
                Self::explicit(width, widths, Tiles::MAX_COLUMNS)?,
                Self::explicit(height, heights, Tiles::MAX_ROWS)?,
            ),
        };
        if tiles.is_some() && columns.len() == 2 && rows.len() == 2 {
            return Err(Error::Value("tiles_enabled_flag"));
        }
        Ok(Self {
            columns,
            rows,
            ctbs,
        })
    }

    fn uniform(total: u32, count: u8, max: u8) -> Result<Vec<u32>, Error> {
        if count > max {
            return Err(Error::Limit("tile dimensions"));
        }
        if count == 0 || u32::from(count) > total {
            return Err(Error::Value("tile count"));
        }
        (0..=count)
            .map(|i| {
                let pos = u64::from(total) * u64::from(i) / u64::from(count);
                u32::try_from(pos).map_err(|_| Error::Value("tile boundary"))
            })
            .collect()
    }

    fn explicit(total: u32, sizes: &[u32], max: u8) -> Result<Vec<u32>, Error> {
        if sizes.len() >= usize::from(max) {
            return Err(Error::Limit("tile dimensions"));
        }
        if total == 0 {
            return Err(Error::Value("tile count"));
        }
        let mut boundaries = Vec::with_capacity(sizes.len() + 2);
        let mut at = 0;
        boundaries.push(at);
        for &size in sizes {
            if size == 0 || size >= total - at {
                return Err(Error::Value("tile size"));
            }
            at += size;
            boundaries.push(at);
        }
        boundaries.push(total);
        Ok(boundaries)
    }

    /// Column boundaries in CTBs, including zero and the coded width rounded up.
    #[must_use]
    pub fn columns(&self) -> &[u32] {
        &self.columns
    }

    /// Row boundaries in CTBs, including zero and the coded height rounded up.
    #[must_use]
    pub fn rows(&self) -> &[u32] {
        &self.rows
    }

    /// Number of CTBs across the coded picture.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.columns[self.columns.len() - 1]
    }

    /// Number of CTB rows in the coded picture.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.rows[self.rows.len() - 1]
    }

    /// Number of CTBs in the whole picture.
    #[must_use]
    pub const fn ctbs(&self) -> u32 {
        self.ctbs
    }

    /// A segment spanning more than one tile contains only whole tiles
    /// (6.3.1). With wavefront synchronization each tile row of CTBs is
    /// a subset. A mid-row start cannot leave that row (7.4.3.3.1).
    pub(crate) fn permits_offsets(&self, raster: u32, sync: bool, offsets: u32) -> bool {
        if offsets == 0 {
            return true;
        }
        let x = raster % self.width();
        let y = raster / self.width();
        let Ok(column) = self.columns.binary_search(&x) else {
            return false;
        };
        let columns = self.columns.len() - 1;
        let row = self.rows.partition_point(|&b| b <= y) - 1;
        if !sync {
            let remaining = (self.rows.len() - 1 - row) * columns - column;
            return y == self.rows[row] && (offsets as usize) < remaining;
        }
        if offsets < self.rows[row + 1] - y {
            return true;
        }
        if y != self.rows[row] {
            return false;
        }

        // The first tile has been crossed. The last subset must now
        // finish a tile, even when successive tile rows differ in height.
        let mut subsets = u64::from(offsets) + 1;
        let mut across = columns - column;
        for pair in self.rows[row..].windows(2) {
            let height = u64::from(pair[1] - pair[0]);
            let in_row = height * across as u64;
            if subsets <= in_row {
                return subsets.is_multiple_of(height);
            }
            subsets -= in_row;
            across = columns;
        }
        false
    }

    /// Tile scan address of a CTB given its picture raster address.
    /// Returns `None` outside the picture.
    #[must_use]
    pub fn tile_scan(&self, raster: u32) -> Option<u32> {
        if raster >= self.ctbs {
            return None;
        }
        let width = self.width();
        let x = raster % width;
        let y = raster / width;
        let (left, w) = span(&self.columns, x);
        let (top, h) = span(&self.rows, y);
        let first = top * width + left * h;
        Some(first + (y - top) * w + (x - left))
    }

    /// Picture raster address of a CTB given its tile scan address.
    /// Returns `None` outside the picture.
    #[must_use]
    pub fn raster(&self, tile_scan: u32) -> Option<u32> {
        if tile_scan >= self.ctbs {
            return None;
        }
        let width = self.width();
        let (top, h) = span(&self.rows, tile_scan / width);
        let row_offset = tile_scan - top * width;
        let (left, w) = span(&self.columns, row_offset / h);
        let offset = row_offset - left * h;
        Some((top + offset / w) * width + left + offset % w)
    }
}

/// Start and length of the interval containing a coordinate inside the grid.
pub(crate) fn span(boundaries: &[u32], pos: u32) -> (u32, u32) {
    let end = boundaries.partition_point(|&b| b <= pos);
    let start = boundaries[end - 1];
    (start, boundaries[end] - start)
}
