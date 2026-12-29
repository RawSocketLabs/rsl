//! Which macroblocks are next to one (section 6.4.12).
//!
//! In a picture where two macroblocks above each other are a pair, one of them can have the rows of one field, while those
//! next to it have rows that follow each other, or the other way round. Then what is on the left of it is spread over two
//! macroblocks (table 6-4).

use crate::decoder::motion::Change;
use crate::decoder::picture::Macroblock;
use crate::decoder::predict::Sides;

/// What is on the left of a macroblock.
#[derive(Clone, Copy)]
pub(super) struct Left {
    /// The macroblock on the left of the first row.
    pub(super) index: usize,

    /// How far behind it the other one of its pair is, if this one has other rows than those.
    distance: usize,

    /// Whether this macroblock is the second one of its pair.
    is_second: bool,

    /// How numbers from there change.
    pub(super) change: Change,
}

impl Left {
    /// One with rows of the same kind.
    pub(super) const fn same(index: usize) -> Self {
        Self {
            index,
            distance: 0,
            is_second: false,
            change: Change::None,
        }
    }

    /// A pair whose rows are of another kind, by its first macroblock.
    pub(super) const fn mixed(
        index: usize,
        distance: usize,
        is_second: bool,
        change: Change,
    ) -> Self {
        Self {
            index,
            distance,
            is_second,
            change,
        }
    }

    /// The other macroblock of the pair, or the same one again if the rows are of the same kind.
    pub(super) const fn other(self) -> usize {
        self.index + self.distance
    }

    /// The macroblock on the left of a row of blocks, and the row there. `rows` is how many a macroblock has.
    pub(super) const fn at(self, row: usize, rows: usize) -> (usize, usize) {
        match self.change {
            Change::None => (self.index, row),
            // The first sample of each block is in an even row, and those are in the first one.
            Change::ToFrame if self.is_second => (self.index, usize::midpoint(row, rows)),
            Change::ToFrame => (self.index, row / 2),
            Change::ToField if 2 * row < rows => (self.index, 2 * row),
            Change::ToField => (self.other(), 2 * row - rows),
        }
    }

    /// The same for the sample above the first one in a row of blocks of 4x4 other than row 0.
    pub(super) const fn above(self, row: usize) -> (usize, usize) {
        match self.change {
            Change::None => (self.index, row - 1),
            Change::ToFrame if self.is_second => (self.other(), 2 + (row - 1) / 2),
            Change::ToFrame => (self.other(), (row - 1) / 2),
            Change::ToField if row < 3 => (self.index, 2 * row - 1),
            Change::ToField => (self.other(), 1),
        }
    }
}

/// Which macroblocks next to one are in the same slice.
#[derive(Clone, Copy)]
pub(super) struct Near {
    pub(super) left: Option<Left>,

    pub(super) above: Option<usize>,

    /// The one above on the left.
    pub(super) corner: Option<usize>,

    /// The row of blocks of 4x4 there that is the nearest.
    pub(super) corner_row: usize,

    /// The one above on the right.
    pub(super) right: Option<usize>,
}

impl Near {
    /// Those of a macroblock in a picture without pairs. `index` is its number, `column` and `row` say where it is, with
    /// `width` of them in a row, and `number` is that of its slice.
    pub(super) fn of(
        all: &[Macroblock],
        index: usize,
        (column, row): (usize, usize),
        width: usize,
        number: u32,
    ) -> Self {
        let near = |is_there: bool, distance: usize| {
            let other = is_there.then(|| index - distance)?;
            (all[other].slice == number).then_some(other)
        };
        Self {
            left: near(column > 0, 1).map(Left::same),
            above: near(row > 0, width),
            corner: near(column > 0 && row > 0, width + 1),
            corner_row: 3,
            right: near(column + 1 < width && row > 0, width - 1),
        }
    }

    /// The same for one of a pair. `is_field` is whether both of them have the rows of a field.
    pub(super) fn in_pair(
        all: &[Macroblock],
        index: usize,
        (column, row): (usize, usize),
        width: usize,
        number: u32,
        is_field: bool,
    ) -> Self {
        let is_second = row % 2 == 1;
        let first = if is_second { index - width } else { index };
        let pair = |is_there: bool, distance: usize| {
            let other = is_there.then(|| first - distance)?;
            (all[other].slice == number).then_some(other)
        };
        let beside = pair(column > 0, 1);
        let left = beside.map(|pair| match Change::new(is_field, all[pair].is_field) {
            Change::None => Left::same(if is_second { pair + width } else { pair }),
            change => Left::mixed(pair, width, is_second, change),
        });
        if is_second && !is_field {
            let is_mixed = beside.is_some_and(|pair| all[pair].is_field);
            return Self {
                left,
                above: (all[first].slice == number).then_some(first),
                corner: beside.map(|pair| if is_mixed { pair + width } else { pair }),
                corner_row: if is_mixed { 1 } else { 3 },
                right: None,
            };
        }
        // Of the pair above, the one that has the nearest row of the same kind.
        let last = |pair: usize| {
            if is_field && !is_second && all[pair].is_field {
                pair
            } else {
                pair + width
            }
        };
        let is_below = row > 1;
        Self {
            left,
            above: pair(is_below, 2 * width).map(last),
            corner: pair(is_below && column > 0, 2 * width + 1).map(last),
            corner_row: 3,
            right: pair(is_below && column + 1 < width, 2 * width - 1).map(last),
        }
    }

    /// Of which of the macroblocks on the left (1) and above (2) something is true.
    pub(super) fn which(&self, all: &[Macroblock], is_so: impl Fn(&Macroblock) -> bool) -> u8 {
        let of = |index: Option<usize>| u8::from(index.is_some_and(|index| is_so(&all[index])));
        of(self.left.map(|left| left.index)) + 2 * of(self.above)
    }

    /// From where a prediction can start, if it can from macroblocks for which `is_usable` is true.
    pub(super) fn usable(&self, is_usable: impl Fn(usize) -> bool) -> Usable {
        let (left, mut corners) = self.left.map_or(([false; 2], [false; 4]), |left| {
            let first = is_usable(left.index);
            let other = first && left.distance == 0 || is_usable(left.other());
            match left.change {
                Change::None => ([first; 2], [first; 4]),
                // The rows of both come in turn.
                Change::ToFrame => ([first && other; 2], [other; 4]),
                Change::ToField => ([first, other], [first, first, first, other]),
            }
        });
        corners[0] = self.corner.is_some_and(&is_usable);
        Usable {
            left,
            corners,
            above: self.above.is_some_and(&is_usable),
            right: self.right.is_some_and(&is_usable),
        }
    }
}

/// Which samples around a macroblock a prediction can start from.
#[derive(Clone, Copy)]
pub(super) struct Usable {
    /// Those on the left of the first half of the rows, and those on the left of the second one.
    pub(super) left: [bool; 2],

    /// For each row of blocks of 4x4, the one above the first one on the left.
    corners: [bool; 4],

    above: bool,

    /// Those above on the right.
    right: bool,
}

impl Usable {
    /// What is around the whole macroblock.
    pub(super) const fn sides(self) -> Sides {
        Sides {
            left: self.left[0] && self.left[1],
            above: self.above,
            corner: self.corners[0],
            right: self.right,
        }
    }

    /// What is around a block of 4x4 in this column and row, by the time that it is predicted.
    pub(super) const fn sides_of_four(self, x: usize, y: usize) -> Sides {
        let right = match (x, y) {
            (3, 0) => self.right,
            (_, 0) => self.above,

            // Those come later.
            (3, _) | (1, 1 | 3) => false,
            _ => true,
        };
        self.sides_of(x, y, y, right)
    }

    /// The same for a block of 8x8.
    pub(super) const fn sides_of_eight(self, x: usize, y: usize) -> Sides {
        let right = match (x, y) {
            (0, 0) => self.above,
            (1, 0) => self.right,
            _ => x == 0,
        };
        self.sides_of(x, y, 2 * y, right)
    }

    /// `row` is that of its first block of 4x4.
    const fn sides_of(self, x: usize, y: usize, row: usize, right: bool) -> Sides {
        Sides {
            left: x > 0 || self.left[row / 2],
            above: y > 0 || self.above,
            corner: match (x, y) {
                (0, _) => self.corners[row],
                (_, 0) => self.above,
                _ => true,
            },
            right,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the sample on the left of row `y` is, for a macroblock beside a pair whose rows are of another kind: whether it
    /// is in the second macroblock of that pair, and its row there. This is table 6-4 with `xN` below 0.
    fn beside(change: Change, is_second: bool, y: usize) -> (bool, usize) {
        match (change, is_second) {
            (Change::ToFrame, false) => (y % 2 == 1, y / 2),
            (Change::ToFrame, true) => (y % 2 == 1, 8 + y / 2),
            (_, false) if y < 8 => (false, 2 * y),
            (_, false) => (true, 2 * y - 16),
            (_, true) if y < 8 => (false, 2 * y + 1),
            (_, true) => (true, 2 * y + 1 - 16),
        }
    }

    /// Each of the cases of [`beside`], with the pair being macroblocks 5 and 15.
    fn mixed() -> impl Iterator<Item = (Change, bool, Left)> {
        let cases =
            [Change::ToFrame, Change::ToField].map(|change| [(change, false), (change, true)]);
        cases
            .into_iter()
            .flatten()
            .map(|(change, is_second)| (change, is_second, Left::mixed(5, 10, is_second, change)))
    }

    #[test]
    fn blocks_on_the_left_are_those_of_table_6_4() {
        for (change, is_second, left) in mixed() {
            let place = |y: usize, rows: usize| {
                let (is_other, row) = beside(change, is_second, y);
                (if is_other { 15 } else { 5 }, row * rows / 16)
            };
            for rows in [2, 4] {
                for row in 0..rows {
                    assert_eq!(left.at(row, rows), place(row * 16 / rows, rows));
                }
            }
            for row in 1..4 {
                assert_eq!(left.above(row), place(4 * row - 1, 4), "{row}");
            }
        }
    }

    #[test]
    fn a_prediction_needs_every_macroblock_that_it_starts_from() {
        for (change, is_second, left) in mixed() {
            let near = Near {
                left: Some(left),
                above: None,
                corner: None,
                corner_row: 3,
                right: None,
            };
            for there in [[false, false], [false, true], [true, false], [true, true]] {
                let usable = near.usable(|index| there[index / 10]);
                let is_there = |y: usize| there[usize::from(beside(change, is_second, y).0)];
                let halves = [0, 8].map(|first| (first..first + 8).all(is_there));
                assert_eq!(usable.left, halves, "{there:?}");
                let corners = [3, 7, 11].map(is_there);
                assert_eq!(usable.corners[1..], corners, "{there:?}");
            }
        }
    }
}
