//! Finds out where the blocks of a B slice come from for which the stream doesn't say so (direct prediction, section
//! 8.4.1.2).

use core::ops::{BitAnd, Shr};

use crate::decoder::canvas::Pixel;
use crate::decoder::kept::Shape;
use crate::decoder::macroblock::{Current, Reader};
use crate::decoder::motion::{Block, Motion, Origin, Vector};
use crate::decoder::order::part;
use crate::decoder::picture::Building;

impl<S: Pixel> Reader<'_, S> {
    /// Notes where these quarters of a macroblock come from, one bit for each. Nothing else about it can be noted yet.
    pub(super) fn set_direct(&mut self, current: &Current, quarters: u8) {
        // This picture says how things move.
        if let Some(second) = self.references.all[1].first() {
            self.picture.is_damaged |= second.is_damaged;
        }
        let motion = if self.slice.is_direct_spatial {
            self.like_those_around(current)
        } else {
            self.like_there(current)
        };
        for quarter in 0..4_usize {
            if quarters.shr(quarter).bitand(1) == 0 {
                continue;
            }
            let block = Block::new(quarter % 2 * 2, quarter / 2 * 2, 2, 2);
            for (all, motion) in self.picture.motion.iter_mut().zip(&motion) {
                all[current.index].copy(motion, block);
            }
        }
    }

    /// The macroblock moves like those around it, but for what is still in the next picture (section 8.4.1.2.2).
    fn like_those_around(&self, current: &Current) -> [Motion; 2] {
        let around = [0, 1].map(|list| self.around(current, list));
        let mut indices = [0, 1].map(|list: usize| around[list].first_index());
        let mut vectors = [Vector::default(); 2];
        if indices == [Motion::NO_INDEX; 2] {
            indices = [0; 2];
        } else {
            for list in 0..2 {
                if indices[list] != Motion::NO_INDEX {
                    vectors[list] = around[list].expected(Block::WHOLE, indices[list], None);
                }
            }
        }
        let places = [0, 1].map(|list: usize| {
            let index = usize::try_from(indices[list]).ok()?;
            Some(self.references.all[list].get(index)?.place)
        });
        let mut motion = [Motion::NONE; 2];
        for list in 0..2 {
            if let Some(place) = places[list] {
                motion[list].set(Block::WHOLE, indices[list], place, vectors[list]);
            }
        }
        let can_be_still = [0, 1].map(|list: usize| {
            indices[list] == 0 && places[list].is_some() && vectors[list] != Vector::default()
        });
        let is_long_term = (self.references.all[1].first()).is_none_or(|next| next.is_long_term);
        if can_be_still == [false; 2] || is_long_term {
            return motion;
        }
        for (block, from) in self.blocks_there() {
            let is_still = (self.origin(current, from))
                .is_some_and(|origin| origin.index == 0 && origin.vector.is_still());
            if is_still {
                for list in (0..2).filter(|&list| can_be_still[list]) {
                    motion[list].set_vector(block, Vector::default());
                }
            }
        }
        motion
    }

    /// The macroblock moves like the one at the same place in the next picture, as far as the time between the pictures
    /// says (section 8.4.1.2.3).
    fn like_there(&self, current: &Current) -> [Motion; 2] {
        let mut motion = [Motion::NONE; 2];
        let references = self.references;
        let [first, second] = &references.all;
        let Some(next) = second.first() else {
            return motion;
        };
        for (block, from) in self.blocks_there() {
            let origin = self
                .origin(current, from)
                .map(|origin| self.adapted(origin));
            // If it doesn't depend on others there, it comes from the first picture, and doesn't move.
            let (index, vector) = origin.map_or((0, Vector::default()), |origin| {
                let is_it = |id| first.iter().position(|reference| reference.id == id);
                // The list should have the picture. Some encoders leave it out and mean the first one, as in four of the
                // streams that the standard has for tests. If one was lost, others say so.
                (origin.picture.and_then(is_it).unwrap_or(0), origin.vector)
            });
            let Some(before) = first.get(index) else {
                return motion;
            };
            let part = part(references.order, before.order, next.order);
            let part = part.filter(|_| !before.is_long_term);
            let vectors = part.map_or([vector, Vector::default()], |part| {
                let scaled = vector.scaled(part);
                [scaled, scaled - vector]
            });
            // There are at most 32.
            let index = index.to_le_bytes()[0].cast_signed();
            motion[0].set(block, index, before.place, vectors[0]);
            motion[1].set(block, 0, next.place, vectors[1]);
        }
        motion
    }

    /// Where a block of the next picture came from, by the number of the one in this macroblock that is at the same place
    /// (table 8-8).
    fn origin(&self, current: &Current, block: usize) -> Option<Origin> {
        let there = self.references.there.as_ref()?;
        let Building { width, size, .. } = *self.picture;
        let (layer, place) = (current.index / size, current.index % size);
        let (row, column) = (place / width, place % width);
        let (y, x) = (block / 4, block % 4);
        let (macroblock, y) = match there.shape {
            Shape::Same => (current.index, y),
            // Two macroblocks have the rows of this one, and each of them only half.
            Shape::Frame => {
                let row = 2 * row + y / 2;
                (2 * layer * size + row * width + column, 2 * y % 4)
            }
            Shape::Field => {
                let above = layer * size / 2 + row / 2 * width + column;
                (above, row % 2 * 2 + y / 2)
            }
        };
        there.origins.of(macroblock, 4 * y + x)
    }

    /// The same place for a picture that is a field, if that one was a frame, or the other way round.
    fn adapted(&self, origin: Origin) -> Origin {
        let shape = self.references.there.as_ref().map(|there| there.shape);
        let Origin {
            picture,
            index,
            vector: Vector { x, y },
        } = origin;
        // The two fields of a frame have numbers next to each other.
        let frame = picture.map(|picture| picture - picture % 2);
        let (picture, y) = match shape {
            Some(Shape::Frame) => {
                let bottom = u32::from(self.picture.field == Some(1));
                (frame.map(|frame| frame + bottom), y / 2)
            }
            Some(Shape::Field) => (frame, y.wrapping_mul(2)),
            _ => (picture, y),
        };
        Origin {
            picture,
            index,
            vector: Vector { x, y },
        }
    }

    /// The blocks that can move apart from each other, each with the number of the one that counts for it in the next
    /// picture. All of a quarter move together if the stream says so, like the block in the corner of the macroblock.
    fn blocks_there(&self) -> impl Iterator<Item = (Block, usize)> + use<S> {
        let is_coarse = self.slice.sequence.has_coarse_direct;
        let (count, size) = if is_coarse { (2, 2) } else { (4, 1) };
        (0..count * count).map(move |place| {
            let (x, y) = (place % count, place / count);
            let from = if is_coarse { 12 * y + 3 * x } else { place };
            (Block::new(x * size, y * size, size, size), from)
        })
    }
}
