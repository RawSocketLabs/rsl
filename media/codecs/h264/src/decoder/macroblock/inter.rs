//! Macroblocks that come from other pictures (sections 7.3.5.1, 7.3.5.2 and 8.4).

use core::ops::{BitAnd, BitOrAssign, Shl, Shr};

use crate::decoder::canvas::Pixel;
use crate::decoder::compensate::{Area, Margin, Mixing, Rows, Taken, Weighting};
use crate::decoder::kept::{Lists, Reference};
use crate::decoder::macroblock::{
    Along, COLOR_PLACES, Current, PLACES, Reader, Source, add_blocks, taken,
};
use crate::decoder::motion::{Around, Block, Change, Motion, Next, Side, Vector};
use crate::decoder::order::part;
use crate::decoder::picture::{Coding, Macroblock};
use crate::{Error, Mix, SliceKind, Weight};

/// The parts that a macroblock has. Each has its own index, and may have a side where its vector is expected to come from.
type Parts = &'static [(Block, Option<Side>)];

/// How a macroblock can be divided: not at all, into halves above each other or next to each other, or into quarters
/// (table 7-13).
const PARTS: [Parts; 4] = [
    &[(Block::WHOLE, None)],
    &[
        (Block::new(0, 0, 4, 2), Some(Side::Above)),
        (Block::new(0, 2, 4, 2), Some(Side::Left)),
    ],
    &[
        (Block::new(0, 0, 2, 4), Some(Side::Left)),
        (Block::new(2, 0, 2, 4), Some(Side::Right)),
    ],
    &[
        (Block::new(0, 0, 2, 2), None),
        (Block::new(2, 0, 2, 2), None),
        (Block::new(0, 2, 2, 2), None),
        (Block::new(2, 2, 2, 2), None),
    ],
];

/// How wide and high the blocks are that a quarter is divided into, in blocks of 4x4 (table 7-17).
const DIVISIONS: [(usize, usize); 4] = [(2, 2), (2, 1), (1, 2), (1, 1)];

/// The lists that a part uses: the first one.
const FIRST: u8 = 1;

/// The second one.
const SECOND: u8 = 2;

/// Both of them.
const BOTH: u8 = 3;

/// The kinds of macroblocks in B slices from number 1 on: which of [`PARTS`] they have, and which lists the first and the
/// last part use (table 7-14).
const KINDS: [(usize, [u8; 2]); 21] = [
    (0, [FIRST; 2]),
    (0, [SECOND; 2]),
    (0, [BOTH; 2]),
    (1, [FIRST; 2]),
    (2, [FIRST; 2]),
    (1, [SECOND; 2]),
    (2, [SECOND; 2]),
    (1, [FIRST, SECOND]),
    (2, [FIRST, SECOND]),
    (1, [SECOND, FIRST]),
    (2, [SECOND, FIRST]),
    (1, [FIRST, BOTH]),
    (2, [FIRST, BOTH]),
    (1, [SECOND, BOTH]),
    (2, [SECOND, BOTH]),
    (1, [BOTH, FIRST]),
    (2, [BOTH, FIRST]),
    (1, [BOTH, SECOND]),
    (2, [BOTH, SECOND]),
    (1, [BOTH; 2]),
    (2, [BOTH; 2]),
];

/// The kinds of quarters in B slices from number 1 on: which lists they use, and which of [`DIVISIONS`] they have (table
/// 7-18).
const QUARTERS: [(u8, u8); 12] = [
    (FIRST, 0),
    (SECOND, 0),
    (BOTH, 0),
    (FIRST, 1),
    (FIRST, 2),
    (SECOND, 1),
    (SECOND, 2),
    (BOTH, 1),
    (BOTH, 2),
    (FIRST, 3),
    (SECOND, 3),
    (BOTH, 3),
];

/// The names of the numbers that say how each list is used, for errors.
const INDEX_NAMES: [&str; 2] = ["ref_idx_l0", "ref_idx_l1"];

/// The same for vectors.
const CHANGE_NAMES: [&str; 2] = ["mvd_l0", "mvd_l1"];

/// How much vectors differ from those that were expected, in the same places as in [`Around`].
type Changes = [[[u8; 2]; 5]; 5];

/// How a macroblock is divided, and which lists its blocks use.
struct Shape {
    parts: Parts,

    /// Which of [`DIVISIONS`] each quarter has. All others than 0 only come with quarters as parts.
    divisions: [u8; 4],

    /// Which lists each quarter uses. None if it is direct.
    lists: [u8; 4],
}

/// Where a block comes from in one of the lists.
#[derive(Clone, Copy)]
struct Spot<'a, S> {
    reference: &'a Reference<S>,

    /// The number of its weight in the list.
    weight: usize,

    vector: Vector,
}

impl Shape {
    /// The blocks that a part is divided into.
    fn blocks(&self, part: Block) -> impl Iterator<Item = Block> + use<> {
        let (width, height) = match self.divisions[part.quarter()] {
            0 => (part.width, part.height),
            division => DIVISIONS[usize::from(division)],
        };
        let rows = (part.y..part.y + part.height).step_by(height);
        rows.flat_map(move |y| {
            let columns = (part.x..part.x + part.width).step_by(width);
            columns.map(move |x| Block::new(x, y, width, height))
        })
    }
}

impl<'a, S: Pixel> Reader<'a, S> {
    /// Whether the macroblock with this number is skipped.
    pub(super) fn read_is_skipped(&mut self, address: usize) -> Result<bool, Error> {
        let current = self.start(address)?;
        let is_read = |other: &Macroblock| other.coding != Coding::Skipped;
        let near = current.near.which(&self.picture.macroblocks, is_read);
        let near = near.count_ones() as usize;
        Ok(match &mut self.source {
            Source::Codes(_) => false,
            Source::Arithmetic(all) if self.slice.kind == SliceKind::B => all.is_skipped_in_b(near),
            Source::Arithmetic(all) => all.is_skipped(near),
        })
    }

    /// Makes a macroblock about which nothing is stored. It moves like those around it.
    pub(super) fn skip(&mut self, mut current: Current) {
        current.macroblock.coding = Coding::Skipped;
        current.macroblock.quantizer = self.quantizer.luma;
        self.has_step = false;
        self.forget_motion(&current);
        if self.slice.kind == SliceKind::B {
            current.macroblock.direct = 15;
            self.set_direct(&current, 15);
            self.compensate_direct(&current);
        } else {
            let vector = self.around(&current, 0).skipped();
            self.set(&current, 0, Block::WHOLE, 0, vector);
            self.compensate(&current, Block::WHOLE);
        }
        self.store(&current);
    }

    /// Reads a macroblock of one of the kinds before those that don't depend on other pictures.
    pub(super) fn read_inter(&mut self, current: &mut Current, kind: u8) -> Result<(), Error> {
        if self.slice.kind == SliceKind::B && kind == 0 {
            current.macroblock.coding = Coding::Direct;
            current.macroblock.direct = 15;
            self.set_direct(current, 15);
            self.compensate_direct(current);
            return self.read_rest(current, self.slice.sequence.has_coarse_direct);
        }
        current.macroblock.coding = Coding::Inter;
        let shape = self.read_shape(kind)?;
        let mut direct = 0;
        for (quarter, lists) in shape.lists.into_iter().enumerate() {
            direct.bitor_assign(u8::from(lists == 0).shl(quarter));
        }
        if direct != 0 {
            current.macroblock.direct = direct;
            self.set_direct(current, direct);
        }
        let mut indices = [[0; 4]; 2];
        // The last kind in P slices only refers to the first picture.
        if self.slice.kind == SliceKind::B || kind < 4 {
            for (list, indices) in indices.iter_mut().enumerate().take(self.slice.lists.len()) {
                *indices = self.read_indices(current, &shape, list)?;
            }
        }
        for (list, indices) in indices.iter().enumerate().take(self.slice.lists.len()) {
            self.read_vectors(current, &shape, list, *indices)?;
        }
        for &(part, _) in shape.parts {
            let quarter = part.quarter();
            if shape.lists[quarter] == 0 {
                self.compensate_quarter(current, quarter);
            } else {
                for block in shape.blocks(part) {
                    self.compensate(current, block);
                }
            }
        }
        let is_coarse = direct == 0 || self.slice.sequence.has_coarse_direct;
        self.read_rest(current, shape.divisions == [0; 4] && is_coarse)
    }

    /// Reads what is after the vectors, and adds it. `is_coarse` is whether no block can be smaller than 8x8.
    fn read_rest(&mut self, current: &mut Current, is_coarse: bool) -> Result<(), Error> {
        let pattern = self.read_pattern(current)?;
        current.macroblock.has_eight = pattern.bitand(15) > 0
            && self.slice.picture.has_eight
            && is_coarse
            && self.read_has_eight(current)?;
        let is_lossless = self.read_frequencies(current, pattern, false)?;
        current.macroblock.coded = current.coded_blocks();
        self.add(current, is_lossless);
        Ok(())
    }

    /// How a macroblock of this kind is divided. If its parts are quarters, reads what each of them is like.
    fn read_shape(&mut self, kind: u8) -> Result<Shape, Error> {
        let mut divisions = [0; 4];
        let mut lists = [FIRST; 4];
        if self.slice.kind == SliceKind::P {
            if kind >= 3 {
                for division in &mut divisions {
                    *division = match &mut self.source {
                        Source::Codes(bits) => bits.small(3, "sub_mb_type")?,
                        Source::Arithmetic(all) => all.division(),
                    };
                }
            }
            return Ok(Shape {
                parts: PARTS[usize::from(kind.min(3))],
                divisions,
                lists,
            });
        }
        if let Some(&(parts, [first, last])) = KINDS.get(usize::from(kind) - 1) {
            lists = match parts {
                1 => [first, first, last, last],
                _ => [first, last, first, last],
            };
            return Ok(Shape {
                parts: PARTS[parts],
                divisions,
                lists,
            });
        }
        for (division, lists) in divisions.iter_mut().zip(&mut lists) {
            let kind = match &mut self.source {
                Source::Codes(bits) => bits.small(12, "sub_mb_type")?,
                Source::Arithmetic(all) => all.division_in_b(),
            };
            (*lists, *division) = match kind {
                0 => (0, 0),
                _ => QUARTERS[usize::from(kind) - 1],
            };
        }
        Ok(Shape {
            parts: PARTS[3],
            divisions,
            lists,
        })
    }

    /// Which picture of a list each part comes from. The number is 0 for those that don't use it.
    fn read_indices(
        &mut self,
        current: &Current,
        shape: &Shape,
        list: usize,
    ) -> Result<[u8; 4], Error> {
        let name = INDEX_NAMES[list];
        let mut indices = [0; 4];
        // There is at least one, and at most 32.
        let most = self.lists(current).all[list]
            .len()
            .saturating_sub(1)
            .to_le_bytes()[0];
        if most == 0 {
            return Ok(indices);
        }
        for (part, _) in shape.parts {
            let quarter = part.quarter();
            if !uses(shape.lists[quarter], list) {
                continue;
            }
            let index = match &mut self.source {
                Source::Codes(bits) if most == 1 => u8::from(!bits.flag()?),
                Source::Codes(bits) => bits.small(most, name)?,
                Source::Arithmetic(all) => {
                    let is_field = current.macroblock.is_field;
                    let of = |index: usize, quarter: usize| {
                        let other = &self.picture.macroblocks[index];
                        // The first two fields are one frame.
                        let least = i8::from(other.is_field && !is_field);
                        self.picture.motion[list][index].indices[quarter] > least
                            && other.direct.shr(quarter).bitand(1) == 0
                    };
                    let left = match quarter % 2 {
                        0 => current.near.left.is_some_and(|left| {
                            let (left, row) = left.at(quarter / 2, 2);
                            of(left, 2 * row + 1)
                        }),
                        _ => indices[quarter - 1] > 0,
                    };
                    let above = match quarter / 2 {
                        0 => (current.near.above).is_some_and(|above| of(above, quarter + 2)),
                        _ => indices[quarter - 2] > 0,
                    };
                    all.index(usize::from(left) + 2 * usize::from(above), most, name)?
                }
            };
            for y in (part.y / 2..2).take(part.height / 2) {
                for x in (part.x / 2..2).take(part.width / 2) {
                    indices[2 * y + x] = index;
                }
            }
        }
        Ok(indices)
    }

    /// Reads and notes where each block comes from in a list.
    fn read_vectors(
        &mut self,
        current: &mut Current,
        shape: &Shape,
        list: usize,
        indices: [u8; 4],
    ) -> Result<(), Error> {
        let mut around = self.around(current, list);
        let mut changes = self.changes_around(current, list);
        for &(part, side) in shape.parts {
            let quarter = part.quarter();
            let lists = shape.lists[quarter];
            if lists == 0 {
                around.copy(&self.picture.motion[list][current.index], part);
                continue;
            }
            if !uses(lists, list) {
                around.set(part, Motion::NO_INDEX, Vector::default());
                continue;
            }
            let index = indices[quarter];
            for block in shape.blocks(part) {
                let change = self.read_change(&mut changes, block, CHANGE_NAMES[list])?;
                let vector = around.expected(block, index.cast_signed(), side) + change;
                around.set(block, index.cast_signed(), vector);
                self.set(current, list, block, index, vector);
            }
        }
        let [right, bottom] = &mut current.macroblock.changes[list];
        for place in 0..4 {
            right[place] = changes[1 + place][4];
            bottom[place] = changes[4][1 + place];
        }
        Ok(())
    }

    /// How the vector of a block differs from the one that is expected.
    fn read_change(
        &mut self,
        changes: &mut Changes,
        block: Block,
        name: &'static str,
    ) -> Result<Vector, Error> {
        match &mut self.source {
            Source::Codes(bits) => {
                let mut read = || {
                    let change = bits.signed(name)?;
                    i16::try_from(change).map_err(|_| Error::Value(name))
                };
                Ok(Vector {
                    x: read()?,
                    y: read()?,
                })
            }
            Source::Arithmetic(all) => {
                let left = changes[1 + block.y][block.x];
                let above = changes[block.y][1 + block.x];
                let sum = |way: usize| u16::from(left[way]) + u16::from(above[way]);
                let change = all.change([sum(0), sum(1)], name)?;
                let short = |change: i16| change.unsigned_abs().min(255).to_le_bytes()[0];
                let short = [short(change.x), short(change.y)];
                for row in changes[1 + block.y..].iter_mut().take(block.height) {
                    row[1 + block.x..][..block.width].fill(short);
                }
                Ok(change)
            }
        }
    }

    /// What is known about the vectors around a macroblock in a list.
    pub(super) fn around(&self, current: &Current, list: usize) -> Around {
        let near = &current.near;
        let all = &self.picture.motion[list];
        if !self.picture.has_pairs {
            let left = near.left.map(|left| left.index);
            return Around::new([left, near.above, near.corner, near.right].map(|index| {
                let motion: &Motion = &all[index?];
                Some(motion)
            }));
        }
        let mut around = Around::new([None; 4]);
        if let Some(left) = near.left {
            for row in 0..4 {
                let (index, there) = left.at(row, 4);
                around.note(Next::Left(row), &all[index], 4 * there + 3, left.change);
            }
            for row in 1..4 {
                let (index, there) = left.above(row);
                around.note(Next::Corner(row), &all[index], 4 * there + 3, left.change);
            }
        }
        let mut note = |next: Next, index: Option<usize>, block: usize| {
            if let Some(index) = index {
                let is_field = self.picture.macroblocks[index].is_field;
                let change = Change::new(current.macroblock.is_field, is_field);
                around.note(next, &all[index], block, change);
            }
        };
        for column in 0..4 {
            note(Next::Above(column), near.above, 12 + column);
        }
        note(Next::Corner(0), near.corner, 4 * near.corner_row + 3);
        note(Next::Right, near.right, 12);
        around
    }

    /// The pictures that a macroblock can refer to. Those with the rows of a field refer to fields.
    pub(super) fn lists(&self, current: &Current) -> &'a Lists<S> {
        let references = self.references;
        let field = current.field.filter(|_| current.macroblock.is_field);
        field
            .and_then(|field| references.fields.get(field))
            .unwrap_or(references)
    }

    /// How much the vectors on the left and above differ from those that were expected.
    fn changes_around(&self, current: &Current, list: usize) -> Changes {
        let mut changes = Changes::default();
        let all = &self.picture.macroblocks;
        if let Some(left) = current.near.left {
            for (row, changes) in changes[1..].iter_mut().enumerate() {
                let (left, row) = left.at(row, 4);
                changes[0] = all[left].changes[list][0][row];
            }
        }
        if let Some(above) = current.near.above {
            changes[0][1..].copy_from_slice(&all[above].changes[list][1]);
        }
        if self.picture.has_pairs {
            let is_field = current.macroblock.is_field;
            let of = |other: usize| Change::new(is_field, all[other].is_field);
            let left = current.near.left.map(|left| left.change);
            let above = current.near.above.map(of);
            for row in &mut changes[1..] {
                left.unwrap_or(Change::None).apply_to_size(&mut row[0]);
            }
            for change in &mut changes[0][1..] {
                above.unwrap_or(Change::None).apply_to_size(change);
            }
        }
        changes
    }

    /// Notes that a block of the macroblock comes from the picture with this index in a list.
    fn set(&mut self, current: &Current, list: usize, block: Block, index: u8, vector: Vector) {
        let Some(reference) = self.lists(current).all[list].get(usize::from(index)) else {
            return;
        };
        let motion = &mut self.picture.motion[list][current.index];
        motion.set(block, index.cast_signed(), reference.place, vector);
    }

    /// Takes a macroblock from where the motion of its blocks says that is not stored, in blocks as large as possible.
    fn compensate_direct(&mut self, current: &Current) {
        let mut motion = self.picture.motion.iter();
        if motion.all(|motion| motion[current.index].is_whole()) {
            self.compensate(current, Block::WHOLE);
        } else {
            for quarter in 0..4 {
                self.compensate_quarter(current, quarter);
            }
        }
    }

    /// The same for a quarter of it.
    fn compensate_quarter(&mut self, current: &Current, quarter: usize) {
        let block = PARTS[3][quarter].0;
        let mut motion = self.picture.motion.iter();
        if motion.all(|motion| motion[current.index].is_same_in(block)) {
            self.compensate(current, block);
        } else {
            for y in block.y..block.y + 2 {
                for x in block.x..block.x + 2 {
                    self.compensate(current, Block::new(x, y, 1, 1));
                }
            }
        }
    }

    /// Takes a block of the macroblock from the one or two places that are noted for it.
    fn compensate(&mut self, current: &Current, block: Block) {
        let references = self.lists(current);
        let from = [0, 1].map(|list| {
            let motion: &Motion = self.picture.motion[list].get(current.index)?;
            let index = usize::try_from(motion.indices[block.quarter()]).ok()?;
            Some(Spot {
                reference: references.all[list].get(index)?,
                // Both fields of a frame have its weight.
                weight: if current.macroblock.is_field {
                    index / 2
                } else {
                    index
                },
                vector: motion.vectors[4 * block.y + block.x],
            })
        });
        for from in from.iter().flatten() {
            self.picture.is_damaged |= from.reference.is_damaged;
        }
        let zero = S::of(0);
        let mut taken = [[zero; 16]; 16];
        let planes = if self.color_rows.is_some() {
            3
        } else {
            self.alike
        };
        for plane in 0..planes {
            let (width, height) = self.picture.block(self.plane + plane);
            let size = [block.width * width / 4, block.height * height / 4];
            let at = [
                current.column * width + block.x * width / 4,
                current.row * height + block.y * height / 4,
            ];
            let bits = self.slice.sequence.format().bits(plane);
            let most = S::of(1_i32.shl(bits) - 1);
            match from {
                [Some(first), Some(second)] => {
                    let mut other = [[zero; 16]; 16];
                    self.take(&mut taken, first, plane, at, size, current.field);
                    self.take(&mut other, second, plane, at, size, current.field);
                    let mixing = self.mixing([first, second], plane, bits, references.order);
                    mixing.apply(&mut taken, &other, size, most);
                }
                [first, second] => {
                    let list = usize::from(first.is_none());
                    let Some(from) = first.or(second) else {
                        return;
                    };
                    self.take(&mut taken, from, plane, at, size, current.field);
                    if let Some(weighting) = self.weighting(from, list, plane, bits) {
                        weighting.apply(&mut taken, size, most);
                    }
                }
            }
            let canvas = self.picture.canvas(self.plane + plane, current.field);
            let rows = canvas.samples[at[1] * canvas.stride + at[0]..].chunks_mut(canvas.stride);
            for (row, taken) in rows.zip(&taken).take(size[1]) {
                row[..size[0]].copy_from_slice(&taken[..size[0]]);
            }
        }
    }

    /// Takes a block of a plane from another picture. It starts in this column and row, and has this size.
    /// `field` is the one it belongs to, if not to a whole frame.
    fn take(
        &self,
        taken: &mut Taken<S>,
        from: Spot<'_, S>,
        plane: usize,
        at: [usize; 2],
        size: [usize; 2],
        field: Option<usize>,
    ) {
        let is_small = plane >= self.alike;
        let there = from.reference.frame.stored(self.plane + plane);
        let there = Rows::new(&there, from.reference.field);
        let most = S::of(1_i32.shl(self.slice.sequence.format().bits(plane)) - 1);
        let (width, height) = self.picture.block(self.plane + plane);
        // The vector counts quarters of a sample of luma. Those are eighths where there are half as many samples.
        let steps = [16 / width, 16 / height].map(|step| if step == 2 { 3_u32 } else { 2 });
        let [x, mut y] = [from.vector.x, from.vector.y].map(i32::from);
        if let (true, 8, Some(own), Some(other)) = (is_small, height, field, from.reference.field) {
            // In 4:2:0, the two fields don't have their rows of color where those of luma are (table 8-10).
            y += match (other, own) {
                (0, 1) => 2,
                (1, 0) => -2,
                _ => 0,
            };
        }
        let ways = [(at[0], x, steps[0]), (at[1], y, steps[1])];
        // No plane has 2^30 samples in a row or column.
        let start = ways.map(|(at, way, step)| i32::try_from(at).unwrap_or(0) + way.shr(step));
        let further = ways.map(|(_, way, step)| {
            let [rest, ..] = way.bitand(1_i32.shl(step) - 1).to_le_bytes();
            if is_small { rest.shl(3 - step) } else { rest }
        });
        let mut room = [[S::of(0); 21]; 21];
        if is_small {
            let area = Area::new(&there, start, size, Margin::TWO, most, &mut room);
            area.color(taken, size, further);
        } else {
            let area = Area::new(&there, start, size, Margin::SIX, most, &mut room);
            area.luma(taken, size, further);
        }
    }

    /// How a plane of a block changes that comes from one place in a list. Its samples have so many `bits`.
    fn weighting(
        &self,
        from: Spot<'_, S>,
        list: usize,
        plane: usize,
        bits: u8,
    ) -> Option<Weighting> {
        let weight = self.slice.lists[list].weights.get(from.weight)?;
        let weighting = Weighting {
            factor: weight.factors[plane].into(),
            offset: i32::from(weight.offsets[plane]).shl(bits - 8),
            shift: self.slice.weight_shifts[usize::from(plane > 0)].into(),
        };
        weighting.is_some().then_some(weighting)
    }

    /// How the two places that a plane of a block comes from become one. `order` is where this picture, or this field of it,
    /// is among those that are shown.
    fn mixing(&self, from: [Spot<'_, S>; 2], plane: usize, bits: u8, order: i32) -> Mixing {
        match self.slice.picture.mix {
            Mix::Even => Mixing::EVEN,
            Mix::Stored => {
                let weights =
                    [0, 1].map(|list| self.slice.lists[list].weights.get(from[list].weight));
                let [Some(first), Some(second)] = weights else {
                    return Mixing::EVEN;
                };
                let offset = |weight: &Weight| i32::from(weight.offsets[plane]).shl(bits - 8);
                Mixing {
                    factors: [first, second].map(|weight| weight.factors[plane].into()),
                    offset: (offset(first) + offset(second) + 1).shr(1_u32),
                    shift: self.slice.weight_shifts[usize::from(plane > 0)].into(),
                }
            }
            Mix::ByDistance => {
                let [first, second] = from.map(|from| from.reference);
                let is_long_term = first.is_long_term || second.is_long_term;
                // The closer one of them is, the more it counts.
                let part = part(order, first.order, second.order)
                    .map(|part| part.shr(2_u32))
                    .filter(|part| !is_long_term && (-64..=128).contains(part));
                let second = part.unwrap_or(32);
                Mixing {
                    factors: [64 - second, second],
                    offset: 0,
                    shift: 5,
                }
            }
        }
    }

    /// Adds what the blocks were off by.
    fn add(&mut self, current: &Current, is_lossless: bool) {
        let along = is_lossless.then_some(Along::Neither);
        for plane in 0..self.alike {
            let coded = current.coded[plane];
            if coded == 0 {
                continue;
            }
            let mut canvas = self.picture.canvas(self.plane + plane, current.field);
            let start = current.at(canvas.stride, (16, 16));
            let frequencies = &mut self.frequencies[256 * plane..][..256];
            if current.macroblock.has_eight {
                let blocks = frequencies.as_chunks_mut::<64>().0;
                for (block, frequencies) in blocks.iter_mut().enumerate() {
                    if coded.shr(4 * block).bitand(15) != 0 {
                        let at = start + 8 * (block / 2) * canvas.stride + 8 * (block % 2);
                        canvas.add::<8>(at, &taken(frequencies, along, 8));
                    }
                }
            } else {
                let blocks = frequencies.as_chunks_mut::<16>().0;
                add_blocks(&mut canvas, start, &PLACES, blocks, coded, along);
            }
        }
        if self.color_rows.is_none() {
            return;
        }
        for plane in 1..3 {
            let coded = current.coded[plane];
            if coded == 0 {
                continue;
            }
            let (width, height) = self.picture.block(plane);
            let mut canvas = self.picture.canvas(plane, current.field);
            let at = current.at(canvas.stride, (width, height));
            let blocks = self.frequencies[256 * plane..].as_chunks_mut::<16>().0;
            let places = &COLOR_PLACES[..height / 2];
            add_blocks(&mut canvas, at, places, blocks, coded, along);
        }
    }
}

/// Whether a block that uses these lists uses the one with this number.
fn uses(lists: u8, list: usize) -> bool {
    lists.shr(list).bitand(1) != 0
}

impl Current {
    /// Which blocks of 4x4 of luma have levels ([`Macroblock::coded`]).
    fn coded_blocks(&self) -> u16 {
        let mut all = 0_u16;
        for (block, (x, y)) in PLACES.into_iter().enumerate() {
            let bits = if self.macroblock.has_eight {
                self.coded[0].shr(block / 4 * 4).bitand(15)
            } else {
                self.coded[0].shr(block).bitand(1)
            };
            all.bitor_assign(u16::from(bits != 0).shl(4 * y + x));
        }
        all
    }
}
