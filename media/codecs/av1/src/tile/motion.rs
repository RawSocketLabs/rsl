//! Motion within a tile (sections 5.11.31 to 5.11.33, 6.10.25 and 7.10.2).

use core::ops::{Range, Shl, Shr};

use crate::Error;
use crate::tile::block::Block;
use crate::tile::cdfs::Vectors;
use crate::tile::symbols::Symbols;
use crate::tile::{Pixel, Tile};

/// Motion in eighths of a luma sample, relative to the current block (`Mv`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Vector {
    /// Positive toward the bottom.
    row: i16,

    /// Positive to the right.
    column: i16,
}

impl Vector {
    /// No motion.
    pub(super) const ZERO: Self = Self { row: 0, column: 0 };

    /// Adds the coded difference, rejecting components outside the permitted range before narrowing.
    fn read(self, symbols: &mut Symbols<'_>, cdfs: &mut Vectors) -> Result<Self, Error> {
        let joint = symbols.next(&mut cdfs.joint);
        let mut component = |index: usize, predicted: i16, changes: bool| {
            if !changes {
                return Ok(predicted);
            }
            let difference = cdfs.difference(symbols, index);
            let value = i32::from(predicted) + difference;
            if value.abs() >= 16_384 {
                return Err(Error::Value("mv"));
            }
            i16::try_from(value).map_err(|_| Error::Value("mv"))
        };
        Ok(Self {
            row: component(0, self.row, joint >= 2)?,
            column: component(1, self.column, joint == 1 || joint == 3)?,
        })
    }

    /// Bounds a candidate to the frame plus a margin of one block and 16 samples (`clamp_mv_row`, `clamp_mv_col`).
    fn clamped(self, block: &Block, rows: u32, columns: u32) -> Self {
        let (width, height) = block.size.units();
        let limit = |value: i16, at: u32, length: u32, total: u32| {
            let low = -32 * (at + length).cast_signed() - 128;
            let high = 32 * (total - at).cast_signed() + 128;
            i16::try_from(i32::from(value).clamp(low, high)).unwrap_or(value)
        };
        Self {
            row: limit(self.row, block.row, height, rows),
            column: limit(self.column, block.column, width, columns),
        }
    }
}

impl Vectors {
    /// One component of a whole-sample displacement (`read_mv_component`).
    fn difference(&mut self, symbols: &mut Symbols<'_>, index: usize) -> i32 {
        let negative = symbols.is(&mut self.sign[index]);
        let class = symbols.next(&mut self.class[index]);
        let whole = if class == 0 {
            i32::from(symbols.is(&mut self.small[index]))
        } else {
            let mut value = 1_i32.shl(class);
            for (bit, cdf) in self.bits[index][..class].iter_mut().enumerate() {
                value += i32::from(symbols.is(cdf)).shl(bit);
            }
            value
        };
        let magnitude = 8 * (whole + 1);
        if negative { -magnitude } else { magnitude }
    }
}

/// Distinct displacements in scan order. Matching blocks increase the weight of an existing entry.
struct Candidates {
    /// Motion and accumulated weight (`RefStackMv`, `WeightStack`).
    entries: [(Vector, u32); 8],

    /// How many entries are occupied.
    count: usize,
}

impl Candidates {
    fn add(&mut self, block: &Block, weight: u32) {
        if !block.is_inter() {
            return;
        }
        let mut used = self.entries[..self.count].iter_mut();
        if let Some(entry) = used.find(|entry| entry.0 == block.copy) {
            entry.1 += weight;
        } else if let Some(entry) = self.entries.get_mut(self.count) {
            *entry = (block.copy, weight);
            self.count += 1;
        }
    }

    /// The nearest group takes precedence. Ties go to the first candidate in scan order.
    fn first(&self, nearest: usize) -> Option<Vector> {
        let count = if nearest == 0 { self.count } else { nearest };
        self.entries[..count]
            .iter()
            .copied()
            .reduce(|a, b| if b.1 > a.1 { b } else { a })
            .map(|entry| entry.0)
    }
}

impl<S: Pixel> Tile<'_, S> {
    /// Looks along a row above or a column to the left (`scan_row` and `scan_col`).
    fn scan(&self, block: &Block, above: bool, distance: u32, candidates: &mut Candidates) {
        let (width, height) = block.size.units();
        let (across, along, length) = if above {
            (block.row, block.column, width)
        } else {
            (block.column, block.row, height)
        };
        let far = distance > 1;
        let offset = if far { distance - across % 2 } else { 1 };
        let Some(line) = across.checked_sub(offset) else {
            return;
        };
        let start = if far { along | 1 } else { along };
        let step = if length >= 16 {
            4
        } else if far {
            2
        } else {
            1
        };
        let mut i = 0;
        while i < length.min(16) {
            let (row, column) = if above {
                (line, start + i)
            } else {
                (start + i, line)
            };
            if !self.rows.contains(&row) || !self.columns.contains(&column) {
                break;
            }
            let Some(neighbor) = self.state.blocks.written(row, column) else {
                break;
            };
            let (w, h) = neighbor.size.units();
            let size = if above { w } else { h };
            let count = size.min(length).max(step);
            candidates.add(neighbor, count * 2);
            i += count;
        }
    }

    /// Candidate for a copy. Only other copies have motion in an intra frame (`find_mv_stack`, `assign_mv`).
    fn predicted_copy(&self, block: &Block) -> Vector {
        let mut candidates = Candidates {
            entries: [(Vector::ZERO, 0); 8],
            count: 0,
        };
        let blocks = &self.state.blocks;
        let (width, height) = block.size.units();
        let corner = |column, candidates: &mut Candidates| {
            if block.row > self.rows.start
                && self.columns.contains(&column)
                && let Some(neighbor) = blocks.written(block.row - 1, column)
            {
                candidates.add(neighbor, 4);
            }
        };
        self.scan(block, true, 1, &mut candidates);
        self.scan(block, false, 1, &mut candidates);
        if width.max(height) <= 16 {
            corner(block.column + width, &mut candidates);
        }
        let nearest = candidates.count;
        if block.column > self.columns.start {
            corner(block.column - 1, &mut candidates);
        }
        self.scan(block, true, 3, &mut candidates);
        self.scan(block, false, 3, &mut candidates);
        if height > 1 {
            self.scan(block, true, 5, &mut candidates);
        }
        if width > 1 {
            self.scan(block, false, 5, &mut candidates);
        }
        if let Some(vector) = candidates.first(nearest) {
            return vector.clamped(block, blocks.rows, blocks.columns);
        }

        // The first superblock row has nothing above it to copy.
        let side = if self.frame.sequence.has_large_blocks {
            128_i16
        } else {
            64
        };
        if block.row - self.rows.start < u32::from(side.cast_unsigned()) / 4 {
            Vector {
                row: 0,
                column: -8 * (side + 256),
            }
        } else {
            Vector {
                row: -8 * side,
                column: 0,
            }
        }
    }

    /// Reads and checks the displacement before any of its samples are used (`is_mv_valid`).
    pub(super) fn read_copy(&mut self, block: &Block) -> Result<Vector, Error> {
        let vector = self
            .predicted_copy(block)
            .read(&mut self.symbols, &mut self.cdfs.copies)?;
        self.symbols.check()?;
        let sequence = &self.frame.sequence;
        let (mut x, mut y) = sequence.layout.step(1);
        if block.chroma.is_none() {
            (x, y) = (1, 1);
        }
        let (width, height) = block.size.units();
        let right = source_end(&self.columns, block.column, width, x, vector.column)?;
        let bottom = source_end(&self.rows, block.row, height, y, vector.row)?;
        let large = u32::from(sequence.has_large_blocks);
        let side = 64 * (1 + large);
        let active = (4 * block.row / side, block.column / 16);
        let source = ((bottom - 1) / side, (right - 1) / 64);
        let columns = (self.columns.end - self.columns.start).div_ceil(16);
        if !available(active, source, columns, large) {
            return Err(Error::Value("mv"));
        }
        Ok(vector)
    }

    /// Uses the luma displacement for each plane. An odd component can fall halfway between color samples.
    pub(super) fn copy_block(&mut self, block: &Block) -> Result<(), Error> {
        let layout = self.frame.sequence.layout;
        for plane in 0..if block.chroma.is_some() { 3 } else { 1 } {
            let size = block
                .size
                .in_plane(layout, plane)
                .ok_or(Error::Value("partition"))?;
            let (width, height) = size.units();
            let (across, down) = layout.step(plane);
            let axis = |at: u32, step: u32, movement: i16| {
                let start = at / step * 4;
                let from = (start * step)
                    .checked_add_signed(i32::from(movement) / 8)
                    .ok_or(Error::Value("mv"))?;
                Ok::<_, Error>((
                    start as usize,
                    (from / step) as usize,
                    (from % step) as usize,
                ))
            };
            let (x, left, extra_x) = axis(block.column, across, block.copy.column)?;
            let (y, top, extra_y) = axis(block.row, down, block.copy.row)?;
            let dest = self.state.picture.stored_mut(plane);
            let stride = dest.stride();
            let samples = dest.into_samples();
            let width = (4 * width as usize).min(stride - x);
            let height = (4 * height as usize).min(samples.len() / stride - y);
            for row in 0..height {
                let from = (top + row) * stride + left;
                let to = (y + row) * stride + x;
                if extra_x == 0 && extra_y == 0 {
                    samples.copy_within(from..from + width, to);
                } else {
                    for i in 0..width {
                        let pair = |at: usize| samples[at].value() + samples[at + extra_x].value();
                        let sum = pair(from + i) + pair(from + i + extra_y * stride);
                        samples[to + i] = S::of((sum + 2).shr(2_u32));
                    }
                }
            }
        }
        Ok(())
    }
}

/// End of the source in luma samples. A small block with shared color reaches into the preceding unit.
fn source_end(
    tile: &Range<u32>,
    at: u32,
    length: u32,
    step: u32,
    movement: i16,
) -> Result<u32, Error> {
    let start = 4 * at.cast_signed() + i32::from(movement) / 8;
    let end = start + 4 * length.cast_signed();
    let extra = if length < step { 4 } else { 0 };
    if start - extra < 4 * tile.start.cast_signed() || end > 4 * tile.end.cast_signed() {
        return Err(Error::Value("mv"));
    }
    Ok(end.cast_unsigned())
}

/// Both scan order and distance from the active decoding front constrain copies. Columns count 64 samples in either
/// superblock size (`INTRABC_DELAY_SB64`).
fn available(active: (u32, u32), source: (u32, u32), columns: u32, large: u32) -> bool {
    let Some(earlier) = active.0.checked_sub(source.0) else {
        return false;
    };
    source.1 + 4 < active.1 + earlier * columns && source.1 + 4 < active.1 + earlier * (5 + large)
}

#[cfg(test)]
mod tests {
    use super::{available, source_end};
    use crate::Error;

    #[test]
    fn the_whole_source_must_fit_in_the_tile() {
        let outside = Err(Error::Value("mv"));
        assert_eq!(source_end(&(16..32), 25, 1, 1, -8 * 36), Ok(68));

        // The preceding four samples share the same color. They need to fit as well.
        assert_eq!(source_end(&(16..32), 25, 1, 2, -8 * 36), outside);
        assert_eq!(source_end(&(16..32), 25, 1, 2, -8 * 32), Ok(72));
        assert_eq!(source_end(&(16..32), 24, 2, 2, 8 * 24), Ok(128));
        assert_eq!(source_end(&(16..32), 24, 2, 2, 8 * 25), outside);
    }

    #[test]
    fn a_copy_must_be_behind_both_decoding_limits() {
        assert!(!available((0, 4), (0, 0), 8, 0));
        assert!(available((0, 5), (0, 0), 8, 0));
        assert!(!available((0, 7), (1, 0), 8, 0));

        // Within the previous row of a wide tile the diagonal limit depends on the superblock size.
        assert!(!available((1, 0), (0, 1), 12, 0));
        assert!(available((1, 0), (0, 1), 12, 1));

        // In a narrow tile the distance in scan order can still be too short.
        assert!(!available((2, 0), (0, 0), 2, 1));
        assert!(available((3, 0), (0, 0), 2, 1));
    }
}
