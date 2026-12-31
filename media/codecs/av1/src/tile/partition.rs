//! How a tile is cut into blocks (section 5.11.4).

use crate::Error;
use crate::tile::Tile;
use crate::tile::canvas::Pixel;
use crate::tile::cdfs::Cdf;
use crate::tile::size::BlockSize;

/// How a square is cut into blocks (`partition`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Partition {
    /// It is one block.
    Whole,

    /// Into an upper and a lower half.
    Rows,

    /// Into a left and a right half.
    Columns,

    /// Into four squares, each of which is cut again.
    Squares,

    /// Into two squares above a half.
    SquaresAbove,

    /// Into a half above two squares.
    SquaresBelow,

    /// Into two squares to the left of a half.
    SquaresLeft,

    /// Into a half to the left of two squares.
    SquaresRight,

    /// Into four quarters above each other.
    FourRows,

    /// Into four quarters next to each other.
    FourColumns,
}

impl Partition {
    /// All of them in the order of the standard. A square of 8x8 samples has only the first four, and one of 128x128 has all
    /// but the last two.
    const ALL: [Self; 10] = [
        Self::Whole,
        Self::Rows,
        Self::Columns,
        Self::Squares,
        Self::SquaresAbove,
        Self::SquaresBelow,
        Self::SquaresLeft,
        Self::SquaresRight,
        Self::FourRows,
        Self::FourColumns,
    ];

    /// Those that cut the left edge, so that they are what is meant if only the lower half is outside of the frame and it is
    /// not cut into rows only.
    pub(super) const CUT_ACROSS: [Self; 6] = [
        Self::Columns,
        Self::Squares,
        Self::SquaresAbove,
        Self::SquaresLeft,
        Self::SquaresRight,
        Self::FourColumns,
    ];

    /// The same for the right half and columns.
    pub(super) const CUT_DOWN: [Self; 6] = [
        Self::Rows,
        Self::Squares,
        Self::SquaresAbove,
        Self::SquaresBelow,
        Self::SquaresLeft,
        Self::FourRows,
    ];
}

impl<const N: usize> Cdf<N> {
    /// How likely it is that one of several ways to cut comes.
    pub(super) fn any(&self, ways: &[Partition]) -> u16 {
        let ways = ways.iter().map(|&way| way as usize).filter(|&way| way < N);
        ways.map(|way| self.only(way)).sum()
    }
}

impl<S: Pixel> Tile<'_, S> {
    /// Reads how a square is cut whose upper left corner is in the frame.
    fn read_cut(&mut self, size: BlockSize, row: u32, column: u32) -> Partition {
        let blocks = &self.state.blocks;
        let (log, _) = size.logs();
        let half = size.units().0 / 2;
        let above = (row > self.rows.start).then(|| blocks.get(row - 1, column));
        let left = (column > self.columns.start).then(|| blocks.get(row, column - 1));
        let is_cut_above = above.is_some_and(|above| above.size.logs().0 < log);
        let is_cut_left = left.is_some_and(|left| left.size.logs().1 < log);
        let context = 2 * usize::from(is_cut_left) + usize::from(is_cut_above);
        let has_rows = row + half < blocks.rows;
        let has_columns = column + half < blocks.columns;

        let modes = &mut self.cdfs.modes;
        let symbols = &mut self.symbols;
        match (has_rows, has_columns) {
            (true, true) => {
                let number = match log {
                    1 => symbols.next(&mut modes.partition_8[context]),
                    5 => symbols.next(&mut modes.partition_128[context]),
                    _ => symbols.next(&mut modes.partition[usize::from(log) - 2][context]),
                };
                Partition::ALL[number]
            }
            (false, false) => Partition::Squares,
            _ => {
                let (whole, ways) = if has_columns {
                    (Partition::Rows, Partition::CUT_ACROSS)
                } else {
                    (Partition::Columns, Partition::CUT_DOWN)
                };
                // Frames have an even number of units, so a square of 8x8 samples is always inside of them.
                let above = match log {
                    5 => modes.partition_128[context].any(&ways),
                    _ => modes.partition[usize::from(log) - 2][context].any(&ways),
                };
                if symbols.is_with(above) {
                    Partition::Squares
                } else {
                    whole
                }
            }
        }
    }

    /// Reads all blocks of a square, as far as they start in the frame (`decode_partition`).
    pub(super) fn read_partition(
        &mut self,
        size: BlockSize,
        row: u32,
        column: u32,
    ) -> Result<(), Error> {
        let (rows, columns) = (self.state.blocks.rows, self.state.blocks.columns);
        if row >= rows || column >= columns {
            return Ok(());
        }
        if size == BlockSize::B4x4 {
            return self.read_block(size, row, column);
        }
        let partition = self.read_cut(size, row, column);
        let part = match partition {
            Partition::Whole => Some(size),
            Partition::Rows | Partition::SquaresAbove | Partition::SquaresBelow => size.cut_down(1),
            Partition::Columns | Partition::SquaresLeft | Partition::SquaresRight => {
                size.cut_across(1)
            }
            Partition::Squares => Some(size.quarter()),
            Partition::FourRows => size.cut_down(2),
            Partition::FourColumns => size.cut_across(2),
        };
        // There must be such a block in the color planes, too.
        let layout = self.frame.sequence.layout;
        let part = part.filter(|part| part.in_plane(layout, 1).is_some());
        let part = part.ok_or(Error::Value("partition"))?;

        let square = size.quarter();
        let half = size.units().0 / 2;
        let (below, right) = (row + half, column + half);
        match partition {
            Partition::Whole => self.read_block(part, row, column),
            Partition::Rows => {
                self.read_block(part, row, column)?;
                if below < rows {
                    self.read_block(part, below, column)?;
                }
                Ok(())
            }
            Partition::Columns => {
                self.read_block(part, row, column)?;
                if right < columns {
                    self.read_block(part, row, right)?;
                }
                Ok(())
            }
            Partition::Squares => {
                self.read_partition(square, row, column)?;
                self.read_partition(square, row, right)?;
                self.read_partition(square, below, column)?;
                self.read_partition(square, below, right)
            }
            Partition::SquaresAbove => {
                self.read_block(square, row, column)?;
                self.read_block(square, row, right)?;
                self.read_block(part, below, column)
            }
            Partition::SquaresBelow => {
                self.read_block(part, row, column)?;
                self.read_block(square, below, column)?;
                self.read_block(square, below, right)
            }
            Partition::SquaresLeft => {
                self.read_block(square, row, column)?;
                self.read_block(square, below, column)?;
                self.read_block(part, row, right)
            }
            Partition::SquaresRight => {
                self.read_block(part, row, column)?;
                self.read_block(square, row, right)?;
                self.read_block(square, below, right)
            }
            Partition::FourRows => {
                let starts = (row..rows).step_by(half as usize / 2).take(4);
                starts
                    .into_iter()
                    .try_for_each(|row| self.read_block(part, row, column))
            }
            Partition::FourColumns => {
                let starts = (column..columns).step_by(half as usize / 2).take(4);
                starts
                    .into_iter()
                    .try_for_each(|column| self.read_block(part, row, column))
            }
        }
    }
}
