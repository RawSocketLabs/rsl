//! Where in other pictures the blocks of a macroblock come from, and what those next to it say about that
//! (section 8.4.1).

use alloc::vec::Vec;
use core::ops::{Add, Shr, Sub};

/// How far away a block is in another picture, in quarters of a sample of luma.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Vector {
    pub(crate) x: i16,
    pub(crate) y: i16,
}

/// Where the blocks of a macroblock come from, as far as that is in one of the two lists of the slice.
#[derive(Clone, Copy)]
pub(crate) struct Motion {
    /// For each block of 4x4, one row after the other.
    pub(crate) vectors: [Vector; 16],

    /// For each block of 8x8, the number of the picture among those that are kept, or [`Motion::NO_PICTURE`].
    pub(crate) pictures: [u8; 4],

    /// For each block of 8x8, the number of the picture in the list of the slice, or [`Motion::NO_INDEX`].
    pub(crate) indices: [i8; 4],
}

/// Where all blocks of a picture came from. Later ones can depend on that (section 8.4.1.2.1).
pub(crate) struct Origins {
    /// For each list, and there for each macroblock. Empty if nothing comes from there.
    motion: [Vec<Motion>; 2],

    /// Whether each macroblock has the rows of one field. Empty if none can.
    fields: Vec<bool>,

    /// Which pictures had the numbers in [`Motion::pictures`] then.
    pictures: Vec<u32>,
}

/// Where a block of such a picture came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Origin {
    /// Which picture that was. No other one gets the same number later.
    pub(crate) picture: Option<u32>,

    /// The number that it had in the list of the slice.
    pub(crate) index: i8,

    pub(crate) vector: Vector,
}

/// A part of a macroblock that is predicted at once. All numbers count blocks of 4x4.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) x: usize,
    pub(crate) y: usize,
    pub(crate) width: usize,
    pub(crate) height: usize,
}

/// Where a vector is expected to be like another one, because of the shape of the block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Left,
    Above,
    Right,
}

/// The vectors in a macroblock and next to it, as far as they are known: a row above it and a column on its left, and
/// one on its right whose first block is the one above on the right.
pub(crate) struct Around {
    vectors: [[Vector; 6]; 5],

    /// The numbers of the pictures in the list of the slice, or [`Motion::NO_INDEX`], or [`Around::UNKNOWN`].
    indices: [[i8; 6]; 5],

    /// For each row of blocks, the one on the left of it that is above, with its index. That can be another one than the
    /// one on the left of the row before, if the macroblock there has other rows.
    corners: [(i8, Vector); 4],
}

/// Where a block next to a macroblock is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// On the left of this row of blocks.
    Left(usize),

    /// The same, but above that row.
    Corner(usize),

    /// Above this column of blocks.
    Above(usize),

    /// Above on the right.
    Right,
}

/// How numbers from a macroblock change for another one, as only one of them has the rows of one field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    /// Not at all: both of them do, or neither.
    None,

    /// This one doesn't.
    ToFrame,

    /// This one does.
    ToField,
}

impl Add for Vector {
    type Output = Self;

    /// They are at most 2^15 long. If a broken stream has longer ones, they start over.
    fn add(self, other: Self) -> Self {
        Self {
            x: self.x.wrapping_add(other.x),
            y: self.y.wrapping_add(other.y),
        }
    }
}

impl Sub for Vector {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self {
            x: self.x.wrapping_sub(other.x),
            y: self.y.wrapping_sub(other.y),
        }
    }
}

impl Vector {
    /// The same way, but `scale` / 256 as far. If a broken stream has one that is too long, it starts over.
    pub(crate) fn scaled(self, scale: i32) -> Self {
        let scaled = |way: i16| {
            let [low, high, ..] = (scale * i32::from(way) + 128).shr(8_u32).to_le_bytes();
            i16::from_le_bytes([low, high])
        };
        Self {
            x: scaled(self.x),
            y: scaled(self.y),
        }
    }

    /// Whether it is not longer than a quarter of a sample, across and down.
    pub(crate) fn is_still(self) -> bool {
        self.x.unsigned_abs().max(self.y.unsigned_abs()) <= 1
    }

    /// Whether both are less than a sample apart. The rows of a field are twice as far apart as those of a frame.
    pub(crate) fn is_near(self, other: Self, is_field: bool) -> bool {
        let down = if is_field { 2 } else { 4 };
        self.x.abs_diff(other.x) < 4 && self.y.abs_diff(other.y) < down
    }
}

impl Change {
    /// For a macroblock, from one next to it. Each has the rows of one field or not.
    pub(crate) const fn new(is_field: bool, from_field: bool) -> Self {
        match (is_field, from_field) {
            (false, true) => Self::ToFrame,
            (true, false) => Self::ToField,
            _ => Self::None,
        }
    }

    /// An index and a vector of the other macroblock (section 8.4.1.3.2). Two fields are one frame, and their rows are
    /// twice as far apart.
    pub(crate) const fn apply(self, index: i8, vector: Vector) -> (i8, Vector) {
        let Vector { x, y } = vector;
        match self {
            _ if index < 0 => (index, vector),
            Self::None => (index, vector),
            Self::ToFrame => (
                index / 2,
                Vector {
                    x,
                    y: y.wrapping_mul(2),
                },
            ),
            // In a frame, there are at most 16 indices.
            Self::ToField => (index.wrapping_mul(2), Vector { x, y: y / 2 }),
        }
    }

    /// The same for how much a vector differs from what was expected (section 9.3.3.1.1.7).
    pub(crate) const fn apply_to_size(self, [_, y]: &mut [u8; 2]) {
        *y = match self {
            Self::None => *y,
            Self::ToFrame => y.saturating_mul(2),
            Self::ToField => *y / 2,
        };
    }
}

impl Motion {
    /// The index of a block that comes from no other picture.
    pub(crate) const NO_INDEX: i8 = -1;

    /// The number of the picture for such a block.
    pub(crate) const NO_PICTURE: u8 = u8::MAX;

    /// That of a macroblock that doesn't depend on others. Wherever there is no picture, the vector is 0.
    pub(crate) const NONE: Self = Self {
        vectors: [Vector { x: 0, y: 0 }; 16],
        pictures: [Self::NO_PICTURE; 4],
        indices: [Self::NO_INDEX; 4],
    };

    /// Whether two blocks, each in a macroblock of its own or in the same one, come from the same picture and from
    /// about the same place next to theirs, or both from none.
    pub(crate) fn is_near(
        &self,
        block: usize,
        other: &Self,
        other_block: usize,
        is_field: bool,
    ) -> bool {
        self.pictures[quarter(block)] == other.pictures[quarter(other_block)]
            && self.vectors[block].is_near(other.vectors[other_block], is_field)
    }

    /// Whether all blocks come from the same picture and the same place next to theirs.
    pub(crate) fn is_whole(&self) -> bool {
        self.indices == [self.indices[0]; 4] && self.vectors == [self.vectors[0]; 16]
    }

    /// Whether all blocks come from the same place next to theirs that are in one of 8x8.
    pub(crate) fn is_same_in(&self, block: Block) -> bool {
        let at = 4 * block.y + block.x;
        let vector = self.vectors[at];
        [at + 1, at + 4, at + 5].map(|at| self.vectors[at]) == [vector; 3]
    }

    /// Notes another vector for a block.
    pub(crate) fn set_vector(&mut self, block: Block, vector: Vector) {
        for vectors in self.vectors.chunks_mut(4).skip(block.y).take(block.height) {
            vectors[block.x..][..block.width].fill(vector);
        }
    }

    /// Takes a block from another macroblock, which is at the same place there.
    pub(crate) fn copy(&mut self, other: &Self, block: Block) {
        for y in block.y..block.y + block.height {
            for x in block.x..block.x + block.width {
                let at = 4 * y + x;
                self.vectors[at] = other.vectors[at];
                self.pictures[quarter(at)] = other.pictures[quarter(at)];
                self.indices[quarter(at)] = other.indices[quarter(at)];
            }
        }
    }

    /// Notes where a block comes from: the picture with this index in the list of the slice, which is number `picture`
    /// of those that are kept.
    pub(crate) fn set(&mut self, block: Block, index: i8, picture: u8, vector: Vector) {
        self.set_vector(block, vector);
        for y in (block.y / 2..4).take(block.height.div_ceil(2)) {
            for x in (block.x / 2..4).take(block.width.div_ceil(2)) {
                self.pictures[2 * y + x] = picture;
                self.indices[2 * y + x] = index;
            }
        }
    }
}

impl Origins {
    /// Those without anything about the pictures.
    pub(crate) const fn new(motion: [Vec<Motion>; 2], fields: Vec<bool>) -> Self {
        Self {
            motion,
            fields,
            pictures: Vec::new(),
        }
    }

    /// The same with the picture for each number in [`Motion::pictures`].
    pub(crate) fn with_pictures(self, pictures: Vec<u32>) -> Self {
        Self { pictures, ..self }
    }

    /// Whether a macroblock has the rows of one field, in a picture that also can have others.
    pub(crate) fn is_field(&self, macroblock: usize) -> bool {
        self.fields.get(macroblock).copied().unwrap_or(false)
    }

    /// Where a block of 4x4 came from, by its number in the macroblock and that of the macroblock. If there are two
    /// places, the one in the first list counts. Nothing if it didn't depend on other pictures.
    pub(crate) fn of(&self, macroblock: usize, block: usize) -> Option<Origin> {
        let quarter = quarter(block);
        let in_list = |list: &Vec<Motion>| {
            let motion = list.get(macroblock)?;
            let index = motion.indices[quarter];
            (index != Motion::NO_INDEX).then(|| Origin {
                picture: (self.pictures)
                    .get(usize::from(motion.pictures[quarter]))
                    .copied(),
                index,
                vector: motion.vectors[block],
            })
        };
        self.motion.iter().find_map(in_list)
    }
}

/// The block of 8x8 that one of 4x4 is in, if both count row by row.
const fn quarter(block: usize) -> usize {
    block / 8 * 2 + block % 4 / 2
}

impl Block {
    /// A whole macroblock.
    pub(crate) const WHOLE: Self = Self::new(0, 0, 4, 4);

    pub(crate) const fn new(x: usize, y: usize, width: usize, height: usize) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// The block of 8x8 that it is in, or the first of them.
    pub(crate) const fn quarter(self) -> usize {
        self.y / 2 * 2 + self.x / 2
    }
}

impl Around {
    /// The index of a block that is not known yet, or in another slice.
    const UNKNOWN: i8 = -2;

    /// What the macroblocks next to one say: the one on the left, the one above, and those above on the left and right.
    pub(crate) fn new([left, above, corner, right]: [Option<&Motion>; 4]) -> Self {
        let mut around = Self {
            vectors: [[Vector::default(); 6]; 5],
            indices: [[Self::UNKNOWN; 6]; 5],
            corners: [(Self::UNKNOWN, Vector::default()); 4],
        };
        let mut set = |row: usize, column: usize, motion: &Motion, block: usize| {
            around.vectors[row][column] = motion.vectors[block];
            around.indices[row][column] = motion.indices[quarter(block)];
        };
        if let Some(right) = right {
            set(0, 5, right, 12);
        }
        for place in 0..4 {
            if let Some(above) = above {
                set(0, 1 + place, above, 12 + place);
            }
            if let Some(left) = left {
                set(1 + place, 0, left, 4 * place + 3);
            }
        }
        if let Some(corner) = corner {
            around.note(Next::Corner(0), corner, 15, Change::None);
        }
        for row in 1..4 {
            around.corners[row] = (around.indices[row][0], around.vectors[row][0]);
        }
        around
    }

    /// Notes what a macroblock next to it says with one of its blocks, or one that has other rows.
    pub(crate) fn note(&mut self, next: Next, motion: &Motion, block: usize, change: Change) {
        let (index, vector) = change.apply(motion.indices[quarter(block)], motion.vectors[block]);
        let (row, column) = match next {
            Next::Corner(row) => {
                self.corners[row] = (index, vector);
                return;
            }
            Next::Left(row) => (1 + row, 0),
            Next::Above(column) => (0, 1 + column),
            Next::Right => (0, 5),
        };
        self.indices[row][column] = index;
        self.vectors[row][column] = vector;
    }

    /// Notes where a block comes from.
    pub(crate) fn set(&mut self, block: Block, index: i8, vector: Vector) {
        let rows = self.vectors.iter_mut().zip(&mut self.indices);
        for (vectors, indices) in rows.skip(1 + block.y).take(block.height) {
            vectors[1 + block.x..][..block.width].fill(vector);
            indices[1 + block.x..][..block.width].fill(index);
        }
    }

    /// Notes where a block of 8x8 comes from whose parts can have vectors of their own.
    pub(crate) fn copy(&mut self, motion: &Motion, block: Block) {
        for y in block.y..block.y + block.height {
            for x in block.x..block.x + block.width {
                let vector = motion.vectors[4 * y + x];
                self.set(
                    Block::new(x, y, 1, 1),
                    motion.indices[block.quarter()],
                    vector,
                );
            }
        }
    }

    /// The vector that is expected for a block from the picture with this index (section 8.4.1.3). If `side` says so,
    /// that is the one there, as long as that is from the same picture.
    pub(crate) fn expected(&self, block: Block, index: i8, side: Option<Side>) -> Vector {
        let at = |row: usize, column: usize| (self.indices[row][column], self.vectors[row][column]);
        let left = at(block.y + 1, block.x);
        let above = at(block.y, block.x + 1);
        let right = match at(block.y, block.x + 1 + block.width) {
            (Self::UNKNOWN, _) if block.x == 0 => self.corners[block.y],
            (Self::UNKNOWN, _) => at(block.y, block.x),
            right => right,
        };
        let aside = match side {
            Some(Side::Left) => Some(left),
            Some(Side::Above) => Some(above),
            Some(Side::Right) => Some(right),
            None => None,
        };
        if let Some((_, vector)) = aside.filter(|(other, _)| *other == index) {
            return vector;
        }
        if above.0 == Self::UNKNOWN && right.0 == Self::UNKNOWN && left.0 != Self::UNKNOWN {
            return left.1;
        }
        let all = [left, above, right];
        let mut same = all.iter().filter(|(other, _)| *other == index);
        match (same.next(), same.next()) {
            (Some((_, vector)), None) => *vector,
            _ => Vector {
                x: middle(all.map(|(_, vector)| vector.x)),
                y: middle(all.map(|(_, vector)| vector.y)),
            },
        }
    }

    /// The first index that any of the macroblocks around has where [`expected`](Self::expected) looks for a whole one,
    /// or [`Motion::NO_INDEX`] (section 8.4.1.2.2).
    pub(crate) fn first_index(&self) -> i8 {
        let right = match self.indices[0][5] {
            Self::UNKNOWN => self.corners[0].0,
            right => right,
        };
        let all = [self.indices[1][0], self.indices[0][1], right];
        let first = all.into_iter().filter(|index| *index >= 0).min();
        first.unwrap_or(Motion::NO_INDEX)
    }

    /// The vector of a macroblock that is skipped in a P slice (section 8.4.1.1).
    pub(crate) fn skipped(&self) -> Vector {
        let is_still = |(index, vector): (i8, Vector)| {
            index == Self::UNKNOWN || index == 0 && vector == Vector::default()
        };
        let left = (self.indices[1][0], self.vectors[1][0]);
        let above = (self.indices[0][1], self.vectors[0][1]);
        if is_still(left) || is_still(above) {
            Vector::default()
        } else {
            self.expected(Block::WHOLE, 0, None)
        }
    }
}

/// The one of three numbers that is neither the largest nor the smallest.
fn middle([a, b, c]: [i16; 3]) -> i16 {
    a.min(b).max(a.max(b).min(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn vector(x: i16, y: i16) -> Vector {
        Vector { x, y }
    }

    /// All of it comes from the picture with this index.
    fn whole(index: i8, vector: Vector) -> Motion {
        Motion {
            vectors: [vector; 16],
            pictures: [0; 4],
            indices: [index; 4],
        }
    }

    /// What is expected for a whole macroblock from picture 0, whose neighbors on the left, above and on the right have
    /// these indices and vectors.
    fn expected(near: [Option<(i8, Vector)>; 3]) -> Vector {
        let [left, above, right] =
            near.map(|near| near.map(|(index, vector)| whole(index, vector)));
        let near = [left.as_ref(), above.as_ref(), None, right.as_ref()];
        Around::new(near).expected(Block::WHOLE, 0, None)
    }

    #[test]
    fn a_vector_is_in_the_middle_of_those_next_to_it() {
        let (a, b, c) = (vector(1, 60), vector(-5, 40), vector(3, 50));
        let all = |indices: [i8; 3]| {
            let [left, above, right] = indices;
            expected([Some((left, a)), Some((above, b)), Some((right, c))])
        };
        assert_eq!(all([0, 0, 0]), vector(1, 50));
        assert_eq!(all([1, 2, 3]), vector(1, 50));
        assert_eq!(all([0, 0, 1]), vector(1, 50));
        // Only one is from the same picture.
        assert_eq!(all([0, 1, 1]), a);
        assert_eq!(all([1, 0, 1]), b);
        assert_eq!(all([1, 1, 0]), c);
    }

    #[test]
    fn a_vector_depends_on_what_is_known() {
        let a = vector(8, -8);
        // What is on the left counts for all, even if it is from another picture.
        assert_eq!(expected([Some((1, a)), None, None]), a);
        assert_eq!(expected([None, None, None]), vector(0, 0));
        // One that is not from another picture is known. Its vector is 0.
        let none = (Motion::NO_INDEX, vector(0, 0));
        assert_eq!(expected([Some((1, a)), Some(none), None]), vector(0, 0));
        assert_eq!(expected([Some((0, a)), Some(none), None]), a);
    }

    #[test]
    fn the_corner_on_the_left_counts_without_the_one_on_the_right() {
        let [left, above, corner] = [
            whole(1, vector(1, 1)),
            whole(1, vector(2, 2)),
            whole(0, vector(7, 9)),
        ];
        let mut around = Around::new([Some(&left), Some(&above), Some(&corner), None]);
        assert_eq!(around.expected(Block::WHOLE, 0, None), vector(7, 9));
        // The block at the bottom right has one that is not known yet on its right, so the first one counts.
        around.set(Block::new(0, 0, 2, 2), 0, vector(30, 31));
        around.set(Block::new(2, 0, 2, 2), 1, vector(5, 5));
        around.set(Block::new(0, 2, 2, 2), 1, vector(6, 6));
        let last = Block::new(2, 2, 2, 2);
        assert_eq!(around.expected(last, 0, None), vector(30, 31));
    }

    #[test]
    fn halves_have_a_side_that_counts_more() {
        let [left, above, right] = [
            whole(0, vector(10, 0)),
            whole(0, vector(20, 0)),
            whole(0, vector(30, 0)),
        ];
        let around = Around::new([Some(&left), Some(&above), None, Some(&right)]);
        let block = Block::new(0, 0, 4, 2);
        assert_eq!(around.expected(block, 0, Some(Side::Above)).x, 20);
        assert_eq!(around.expected(block, 0, Some(Side::Left)).x, 10);
        let block = Block::new(2, 0, 2, 4);
        assert_eq!(around.expected(block, 0, Some(Side::Right)).x, 30);
        // None of them is from this picture.
        assert_eq!(around.expected(Block::WHOLE, 1, Some(Side::Left)).x, 20);
    }

    #[test]
    fn a_skipped_macroblock_stays_where_it_is_next_to_a_still_one() {
        let skipped = |left: Option<Motion>, above: Option<Motion>| {
            Around::new([left.as_ref(), above.as_ref(), None, None]).skipped()
        };
        let moving = || Some(whole(0, vector(4, 4)));
        assert_eq!(skipped(moving(), moving()), vector(4, 4));
        assert_eq!(skipped(moving(), None), vector(0, 0));
        assert_eq!(skipped(None, moving()), vector(0, 0));
        assert_eq!(
            skipped(Some(whole(0, vector(0, 0))), moving()),
            vector(0, 0)
        );
        // This one doesn't move either, but is from another picture.
        let other = || Some(whole(1, vector(0, 0)));
        assert_eq!(skipped(other(), moving()), vector(4, 4));
    }

    #[test]
    fn blocks_are_noted_where_they_are() {
        let mut motion = Motion::NONE;
        motion.set(Block::new(2, 0, 2, 4), 1, 9, vector(3, 4));
        assert_eq!(motion.indices, [-1, 1, -1, 1]);
        assert_eq!(motion.pictures, [255, 9, 255, 9]);
        motion.set(Block::new(1, 3, 1, 1), 2, 7, vector(5, 6));
        assert_eq!(motion.indices, [-1, 1, 2, 1]);
        for (place, found) in motion.vectors.into_iter().enumerate() {
            let expected = match place {
                13 => vector(5, 6),
                _ if place % 4 >= 2 => vector(3, 4),
                _ => vector(0, 0),
            };
            assert_eq!(found, expected, "{place}");
        }
    }
}
