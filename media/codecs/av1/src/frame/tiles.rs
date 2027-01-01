//! The tiles that a frame is cut into, which don't depend on each other.

use alloc::vec::Vec;
use core::ops::{BitOr, Range, Shl, Shr};

use crate::bits::Bits;
use crate::frame::Size;
use crate::{Error, Sequence};

/// The most columns of tiles, and the most rows.
const MOST: u32 = 64;

/// Where the tiles are (`tile_info`).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tiles {
    /// Where each column of tiles starts, in units of 4 samples, and where the last one ends (`MiColStarts`).
    pub columns: Vec<u32>,

    /// Where each row of tiles starts, in units of 4 samples, and where the last one ends (`MiRowStarts`).
    pub rows: Vec<u32>,

    /// Which tile's probabilities are kept for later frames (`context_update_tile_id`).
    pub context: u16,

    /// How many bytes the size of each tile takes (`TileSizeBytes`): 1 to 4. 0 if there is only one tile, which has no
    /// size.
    pub(crate) size_len: u8,
}

/// The size of a frame in superblocks, and what tiles can be made of it.
struct Superblocks {
    /// How many units of 4 samples a superblock has each way, as a power of 2.
    shift: u32,

    /// How many there are next to each other.
    columns: u32,

    /// How many there are above each other.
    rows: u32,

    /// The most columns that a tile may have.
    most_columns: u32,

    /// The fewest tiles that are allowed, as a power of 2, so that none is too large (`minLog2Tiles`).
    fewest: u32,
}

/// The smallest power of 2 that makes `size` reach `target` (`tile_log2`).
fn doublings(size: u32, target: u32) -> u32 {
    target.div_ceil(size).next_power_of_two().ilog2()
}

impl Superblocks {
    fn new(sequence: &Sequence, size: &Size) -> Self {
        let shift = if sequence.has_large_blocks { 5 } else { 4 };
        let columns = size.columns().div_ceil(1_u32.shl(shift));
        let rows = size.rows().div_ceil(1_u32.shl(shift));

        // A tile has at most 4096 samples across, and at most 4096x2304 in all.
        let most_columns = 1024_u32.shr(shift);
        let most = (1024_u32 * 576).shr(2 * shift);
        let fewest = doublings(most_columns, columns).max(doublings(most, columns * rows));
        Self {
            shift,
            columns,
            rows,
            most_columns,
            fewest,
        }
    }

    /// Reads into how many parts something is cut, and gives the size of each.
    fn read_even(bits: &mut Bits<'_>, count: u32, fewest: u32) -> Result<(u32, u32), Error> {
        let most = doublings(1, count.min(MOST));
        let mut parts = fewest;
        while parts < most && bits.flag()? {
            parts += 1;
        }
        Ok((parts, count.div_ceil(1_u32.shl(parts))))
    }

    /// Where parts of the same size start, and where the last one ends.
    fn even(&self, count: u32, step: u32, end: u32) -> Vec<u32> {
        let starts = (0..count).step_by(step as usize);
        starts.map(|at| at.shl(self.shift)).chain([end]).collect()
    }

    /// Reads parts of different sizes: where they start, where the last one ends and the size of the largest.
    fn read_uneven(
        &self,
        bits: &mut Bits<'_>,
        count: u32,
        most: u32,
        end: u32,
    ) -> Result<(Vec<u32>, u32), Error> {
        let mut starts = Vec::new();
        let (mut at, mut largest) = (0, 0);
        while at < count {
            if starts.len() == MOST as usize {
                return Err(Error::Value("tile_info"));
            }
            starts.push(at.shl(self.shift));
            let size = bits.below(most.min(count - at))? + 1;
            largest = largest.max(size);
            at += size;
        }
        starts.push(end);
        Ok((starts, largest))
    }
}

impl Tiles {
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        sequence: &Sequence,
        size: &Size,
    ) -> Result<Self, Error> {
        let blocks = Superblocks::new(sequence, size);
        let (columns, rows);
        if bits.flag()? {
            let fewest = doublings(blocks.most_columns, blocks.columns);
            let (parts, step) = Superblocks::read_even(bits, blocks.columns, fewest)?;
            columns = blocks.even(blocks.columns, step, size.columns());
            let fewest = blocks.fewest.saturating_sub(parts);
            let (_, step) = Superblocks::read_even(bits, blocks.rows, fewest)?;
            rows = blocks.even(blocks.rows, step, size.rows());
        } else {
            let widest;
            let (count, most) = (blocks.columns, blocks.most_columns);
            (columns, widest) = blocks.read_uneven(bits, count, most, size.columns())?;
            let mut area = blocks.columns * blocks.rows;
            if blocks.fewest > 0 {
                area = area.shr(blocks.fewest + 1);
            }
            let most = (area / widest).max(1);
            (rows, _) = blocks.read_uneven(bits, blocks.rows, most, size.rows())?;
        }
        let mut tiles = Self {
            columns,
            rows,
            context: 0,
            size_len: 0,
        };
        if tiles.count() > 1 {
            tiles.context = bits.short(tiles.number_bits())?;
            if u32::from(tiles.context) >= tiles.count() {
                return Err(Error::Value("context_update_tile_id"));
            }
            tiles.size_len = bits.byte(2)? + 1;
        }
        Ok(tiles)
    }

    /// How many columns and rows of tiles there are, at most 64 each.
    pub(crate) fn grid(&self) -> (u32, u32) {
        let count = |starts: &[u32]| u32::try_from(starts.len() - 1).unwrap_or(MOST);
        (count(&self.columns), count(&self.rows))
    }

    /// How many tiles there are.
    #[must_use]
    pub fn count(&self) -> u32 {
        let (columns, rows) = self.grid();
        columns * rows
    }

    /// The rows and columns of the tile with a number, in units of 4 samples.
    pub(crate) fn place(&self, number: u32) -> (Range<u32>, Range<u32>) {
        let (across, _) = self.grid();
        let part = |starts: &[u32], at: u32| starts[at as usize]..starts[at as usize + 1];
        (
            part(&self.rows, number / across),
            part(&self.columns, number % across),
        )
    }

    /// How many bits the number of a tile takes (`TileColsLog2` plus `TileRowsLog2`).
    fn number_bits(&self) -> u32 {
        let (columns, rows) = self.grid();
        doublings(1, columns) + doublings(1, rows)
    }

    /// Reads which tiles a group has, the first and the last one (`tile_group_obu`). `is_alone` tells whether the group
    /// comes in a unit without the header of the frame.
    pub(crate) fn read_group<'a>(
        &self,
        bits: &mut Bits<'a>,
        is_alone: bool,
    ) -> Result<Group<'a>, Error> {
        let (mut first, mut last) = (0, self.count() - 1);
        if last > 0 && bits.flag()? {
            if !is_alone {
                return Err(Error::Value("tile_start_and_end_present_flag"));
            }
            let count = self.number_bits();
            (first, last) = (bits.take(count)?, bits.take(count)?);
            if last >= self.count() || last < first {
                return Err(Error::Value("tg_end"));
            }
        }
        bits.align()?;
        Ok(Group {
            first,
            last,
            size_len: self.size_len,
            bytes: bits.rest(),
        })
    }
}

/// Some tiles of a frame that come together.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Group<'a> {
    /// The number of the first one.
    pub(crate) first: u32,

    /// The number of the last one.
    pub(crate) last: u32,

    /// How many bytes the size of each one takes, except for the last one, which has none.
    size_len: u8,

    /// All of them.
    bytes: &'a [u8],
}

impl<'a> Group<'a> {
    /// Takes the next tile: its number and its bytes. If its size is wrong, nothing can be known of those after it.
    pub(crate) fn next(&mut self) -> Option<Result<(u32, &'a [u8]), Error>> {
        if self.first > self.last {
            return None;
        }
        let number = self.first;
        let bytes = self.take(number == self.last);
        self.first = bytes.map_or(self.last, |_| number) + 1;
        Some(bytes.map(|bytes| (number, bytes)))
    }

    /// Takes the bytes of a tile.
    fn take(&mut self, is_last: bool) -> Result<&'a [u8], Error> {
        if is_last {
            return Ok(self.bytes);
        }
        let (size, rest) = self
            .bytes
            .split_at_checked(self.size_len.into())
            .ok_or(Error::Short)?;
        let size = size.iter().rfold(0_usize, |size, &byte| {
            size.shl(8_u32).bitor(usize::from(byte))
        });
        let size = size.checked_add(1).ok_or(Error::Short)?;
        let (tile, rest) = rest.split_at_checked(size).ok_or(Error::Short)?;
        self.bytes = rest;
        Ok(tile)
    }
}

#[cfg(test)]
mod tests {
    use core::iter;

    use alloc::vec;

    use super::{Group, MOST, Superblocks, Tiles, doublings};
    use crate::Error;
    use crate::bits::Bits;

    /// The standard gives the number of a tile as many bits as were read, which come out of the count of tiles as well.
    #[test]
    fn numbers_of_tiles_have_as_many_bits_as_were_read() {
        for count in 1..=1024 {
            for parts in 0..=doublings(1, count.min(MOST)) {
                let ones = 0xFF_u8.unbounded_shl(8 - parts);
                let (read, step) =
                    Superblocks::read_even(&mut Bits::new(&[ones]), count, 0).unwrap();
                assert_eq!(read, parts);
                let tiles = Tiles {
                    columns: (0..count)
                        .step_by(step as usize)
                        .chain(iter::once(count))
                        .collect(),
                    rows: vec![0, 1],
                    context: 0,
                    size_len: 0,
                };
                assert_eq!(
                    tiles.number_bits(),
                    parts,
                    "{count} superblocks in 2^{parts} parts"
                );
            }
        }
    }

    /// Its size plus 1 doesn't fit into 32 bits, which matters where addresses have no more than that.
    #[test]
    fn a_tile_larger_than_any_file_is_an_error() {
        let mut tiles = Group {
            first: 0,
            last: 1,
            size_len: 4,
            bytes: &[0xFF, 0xFF, 0xFF, 0xFF, 1, 2, 3],
        };
        assert_eq!(tiles.next(), Some(Err(Error::Short)));
        assert_eq!(tiles.next(), None);
    }
}
