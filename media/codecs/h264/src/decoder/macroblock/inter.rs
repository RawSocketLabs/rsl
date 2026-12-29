//! Macroblocks that come from other pictures (sections 7.3.5.1, 7.3.5.2 and 8.4).

use core::ops::{BitAnd, BitOrAssign, Shl, Shr};

use crate::Error;
use crate::decoder::canvas::Pixel;
use crate::decoder::compensate::{Area, Margin, Weighting};
use crate::decoder::macroblock::{
    Along, COLOR_PLACES, Current, PLACES, Reader, Source, add_blocks, taken,
};
use crate::decoder::motion::{Around, Block, Motion, Side, Vector};
use crate::decoder::picture::{Coding, Macroblock};

/// How a macroblock is divided, for each kind of it (table 7-13). Each part has its own index, and may have a side where
/// its vector is expected to come from.
const PARTS: [&[(Block, Option<Side>)]; 4] = [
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

/// How wide and high the blocks are that a part of 8x8 is divided into, in blocks of 4x4 (table 7-17).
const DIVISIONS: [(usize, usize); 4] = [(2, 2), (2, 1), (1, 2), (1, 1)];

/// How much vectors differ from those that were expected, in the same places as in [`Around`].
type Changes = [[[u8; 2]; 5]; 5];

impl<S: Pixel> Reader<'_, S> {
    /// Whether the macroblock with this number is skipped.
    pub(super) fn read_is_skipped(&mut self, address: usize) -> Result<bool, Error> {
        let current = self.start(address)?;
        let is_read = |other: &Macroblock| other.coding != Coding::Skipped;
        let near = current.near.which(&self.picture.macroblocks, is_read);
        Ok(match &mut self.source {
            Source::Codes(_) => false,
            Source::Arithmetic(all) => all.is_skipped(near.count_ones() as usize),
        })
    }

    /// Makes a macroblock about which nothing is stored. It moves like those around it.
    pub(super) fn skip(&mut self, mut current: Current) {
        current.macroblock.coding = Coding::Skipped;
        current.macroblock.quantizer = self.quantizer.luma;
        self.has_step = false;
        let vector = self.around(&current).skipped();
        self.take(&current, Block::WHOLE, 0, vector);
        self.store(&current);
    }

    /// Reads a macroblock of one of the first five kinds.
    pub(super) fn read_inter(&mut self, current: &mut Current, kind: u8) -> Result<(), Error> {
        current.macroblock.coding = Coding::Inter;
        let parts = PARTS[usize::from(kind.min(3))];
        let mut divisions = [0; 4];
        if kind >= 3 {
            for division in &mut divisions {
                *division = match &mut self.source {
                    Source::Codes(bits) => bits.small(3, "sub_mb_type")?,
                    Source::Arithmetic(all) => all.division(),
                };
            }
        }
        // The fourth kind only refers to the first picture.
        let indices = if kind == 4 {
            [0; 4]
        } else {
            self.read_indices(current, parts)?
        };
        self.read_vectors(current, parts, indices, divisions)?;

        let pattern = self.read_pattern(current)?;
        current.macroblock.has_eight = pattern.bitand(15) > 0
            && self.slice.picture.has_eight
            && divisions == [0; 4]
            && self.read_has_eight(current)?;
        let is_lossless = self.read_frequencies(current, pattern, false)?;
        current.macroblock.coded = current.coded_blocks();
        self.add(current, is_lossless);
        Ok(())
    }

    /// Which picture each part comes from.
    fn read_indices(
        &mut self,
        current: &Current,
        parts: &[(Block, Option<Side>)],
    ) -> Result<[u8; 4], Error> {
        const NAME: &str = "ref_idx_l0";
        let mut indices = [0; 4];
        // There is at least one, and at most 32.
        let most = self.references.len().saturating_sub(1).to_le_bytes()[0];
        if most == 0 {
            return Ok(indices);
        }
        for (part, _) in parts {
            let quarter = part.quarter();
            let index = match &mut self.source {
                Source::Codes(bits) if most == 1 => u8::from(!bits.flag()?),
                Source::Codes(bits) => bits.small(most, NAME)?,
                Source::Arithmetic(all) => {
                    let of = |index: Option<usize>, quarter: usize| {
                        index.is_some_and(|index| self.picture.motion[index].indices[quarter] > 0)
                    };
                    let left = match quarter % 2 {
                        0 => of(current.near.left, quarter + 1),
                        _ => indices[quarter - 1] > 0,
                    };
                    let above = match quarter / 2 {
                        0 => of(current.near.above, quarter + 2),
                        _ => indices[quarter - 2] > 0,
                    };
                    all.index(usize::from(left) + 2 * usize::from(above), most)?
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

    /// Reads where each block comes from, and takes it from there.
    fn read_vectors(
        &mut self,
        current: &mut Current,
        parts: &[(Block, Option<Side>)],
        indices: [u8; 4],
        divisions: [u8; 4],
    ) -> Result<(), Error> {
        let mut around = self.around(current);
        let mut changes = self.changes_around(current);
        for &(part, side) in parts {
            let index = indices[part.quarter()];
            let (width, height) = match divisions[part.quarter()] {
                0 => (part.width, part.height),
                division => DIVISIONS[usize::from(division)],
            };
            for y in (part.y..part.y + part.height).step_by(height) {
                for x in (part.x..part.x + part.width).step_by(width) {
                    let block = Block::new(x, y, width, height);
                    let change = self.read_change(&mut changes, block)?;
                    let expected = around.expected(block, index.cast_signed(), side);
                    let vector = expected + change;
                    around.set(block, index.cast_signed(), vector);
                    self.take(current, block, index, vector);
                }
            }
        }
        for place in 0..4 {
            current.macroblock.changes[0][place] = changes[1 + place][4];
            current.macroblock.changes[1][place] = changes[4][1 + place];
        }
        Ok(())
    }

    /// How the vector of a block differs from the one that is expected.
    fn read_change(&mut self, changes: &mut Changes, block: Block) -> Result<Vector, Error> {
        const NAME: &str = "mvd_l0";
        match &mut self.source {
            Source::Codes(bits) => {
                let mut read = || {
                    let change = bits.signed(NAME)?;
                    i16::try_from(change).map_err(|_| Error::Value(NAME))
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
                let change = all.change([sum(0), sum(1)])?;
                let short = |change: i16| change.unsigned_abs().min(255).to_le_bytes()[0];
                let short = [short(change.x), short(change.y)];
                for row in changes[1 + block.y..].iter_mut().take(block.height) {
                    row[1 + block.x..][..block.width].fill(short);
                }
                Ok(change)
            }
        }
    }

    /// What is known about the vectors around a macroblock.
    fn around(&self, current: &Current) -> Around {
        let near = &current.near;
        Around::new(
            [near.left, near.above, near.corner, near.right].map(|index| {
                let motion: &Motion = &self.picture.motion[index?];
                Some(motion)
            }),
        )
    }

    /// How much the vectors on the left and above differ from those that were expected.
    fn changes_around(&self, current: &Current) -> Changes {
        let mut changes = Changes::default();
        let all = &self.picture.macroblocks;
        if let Some(left) = current.near.left {
            for (row, change) in changes[1..].iter_mut().zip(all[left].changes[0]) {
                row[0] = change;
            }
        }
        if let Some(above) = current.near.above {
            changes[0][1..].copy_from_slice(&all[above].changes[1]);
        }
        changes
    }

    /// Takes a block of the macroblock from the picture with this index, and notes that it comes from there.
    fn take(&mut self, current: &Current, block: Block, index: u8, vector: Vector) {
        let Some(reference) = self.references.get(usize::from(index)) else {
            return;
        };
        self.picture.is_damaged |= reference.is_damaged;
        let motion = &mut self.picture.motion[current.index];
        motion.set(block, index.cast_signed(), reference.place, vector);

        let zero = S::of(0);
        let mut taken = [[zero; 16]; 16];
        let mut room = [[zero; 21]; 21];
        let planes = if self.color_rows.is_some() {
            3
        } else {
            self.alike
        };
        for plane in 0..planes {
            let is_small = plane >= self.alike;
            let there = reference.frame.stored(self.plane + plane);
            let (width, height) = self.picture.block(self.plane + plane);
            let canvas = self.picture.canvas(self.plane + plane);
            let most = S::of(canvas.most);
            let size = [block.width * width / 4, block.height * height / 4];
            let at = [
                current.column * width + block.x * width / 4,
                current.row * height + block.y * height / 4,
            ];
            // The vector counts quarters of a sample of luma. Those are eighths where there are half as many samples.
            let steps = [16 / width, 16 / height].map(|step| if step == 2 { 3_u32 } else { 2 });
            let ways = [(at[0], vector.x, steps[0]), (at[1], vector.y, steps[1])];
            // No plane has 2^30 samples in a row or column.
            let from = ways
                .map(|(at, way, step)| i32::try_from(at).unwrap_or(0) + i32::from(way).shr(step));
            let further = ways.map(|(_, way, step)| {
                let [rest, _] = way.bitand(1_i16.shl(step) - 1).to_le_bytes();
                if is_small { rest.shl(3 - step) } else { rest }
            });
            if is_small {
                let area = Area::new(&there, from, size, Margin::TWO, most, &mut room);
                area.color(&mut taken, size, further);
            } else {
                let area = Area::new(&there, from, size, Margin::SIX, most, &mut room);
                area.luma(&mut taken, size, further);
            }
            if let Some(weight) = self.slice.lists[0].weights.get(usize::from(index)) {
                let bits = self.slice.sequence.format().bits(plane);
                let weighting = Weighting {
                    factor: weight.factors[plane].into(),
                    offset: i32::from(weight.offsets[plane]).shl(bits - 8),
                    shift: self.slice.weight_shifts[usize::from(plane > 0)].into(),
                };
                if weighting.is_some() {
                    weighting.apply(&mut taken, size, most);
                }
            }
            let rows = canvas.samples[at[1] * canvas.stride + at[0]..].chunks_mut(canvas.stride);
            for (row, taken) in rows.zip(&taken).take(size[1]) {
                row[..size[0]].copy_from_slice(&taken[..size[0]]);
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
            let mut canvas = self.picture.canvas(self.plane + plane);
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
            let mut canvas = self.picture.canvas(plane);
            let at = current.at(canvas.stride, (width, height));
            let blocks = self.frequencies[256 * plane..].as_chunks_mut::<16>().0;
            let places = &COLOR_PLACES[..height / 2];
            add_blocks(&mut canvas, at, places, blocks, coded, along);
        }
    }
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
