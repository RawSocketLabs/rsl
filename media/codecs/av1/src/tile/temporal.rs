//! Motion across frames on an 8x8 grid (sections 7.9, 7.10.2.5, 7.10.2.6 and 7.19).

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;

use super::block::{Block, Blocks};
use super::motion::{Motion, NONE, Vector};
use super::stack::Stack;
use super::{Kept, Pixel, Tile, buffer};
use crate::{Error, Frame, Inter};

/// A displacement and its positive distance in display order. Zero distance marks a hole.
#[derive(Clone, Copy, Debug)]
struct Sample {
    /// In eighths of a luma sample, toward a past reference.
    vector: Vector,

    /// A value above 31 displaces an earlier candidate but cannot itself be projected.
    span: u8,
}

impl Sample {
    const EMPTY: Self = Self {
        vector: Vector::ZERO,
        span: 0,
    };

    /// Only the last eligible reference of a pair survives. Spans over 31 can never be projected.
    fn of(motion: Motion, spans: [u8; 8]) -> Self {
        let mut sample = Self::EMPTY;
        for (reference, vector) in core::iter::zip(motion.references, motion.vectors) {
            if reference == NONE || reference == 0 {
                continue;
            }
            let span = spans[usize::from(reference)];
            if span != 0
                && vector.row.unsigned_abs() <= 4095
                && vector.column.unsigned_abs() <= 4095
            {
                sample = Self { vector, span };
            }
        }
        sample
    }

    /// Scales motion in display time, rounding halves away from zero (`get_mv_projection`).
    fn project(self, distance: i16) -> Vector {
        let reciprocal = 16384 / i32::from(self.span);
        let factor = i32::from(distance.clamp(-31, 31)) * reciprocal;
        let scale = |value: i16| {
            let product = i32::from(value) * factor;
            let scaled = product.signum() * ((product.abs() + 8192) / 16384);
            i16::try_from(scaled.clamp(-16383, 16383)).expect("clipped motion")
        };
        Vector {
            row: scale(self.vector.row),
            column: scale(self.vector.column),
        }
    }
}

/// Saved vectors or their projection onto the grid of the frame being decoded. Each source overwrites all seven
/// destinations together, so the final scaling to a chosen reference can wait until the block requests it.
#[derive(Debug, Default)]
pub(super) struct Field {
    /// Number of 8x8 squares across.
    width: usize,

    /// One displacement per square in raster order.
    cells: Vec<Sample>,
}

impl Field {
    pub(super) fn new(frame: &Frame, needed: bool, left: &mut u64) -> Result<Self, Error> {
        if !needed {
            return Ok(Self::default());
        }
        let width = (frame.size.columns() / 2) as usize;
        let height = (frame.size.rows() / 2) as usize;
        Ok(Self {
            width,
            cells: buffer(width * height, Sample::EMPTY, left)?,
        })
    }

    pub(super) fn bytes(&self) -> u64 {
        (self.cells.len() * size_of::<Sample>()) as u64
    }

    /// Saves only odd rows and columns of the 4x4 grid. Blocks cut short by a missing tile leave holes.
    pub(super) fn save(&mut self, frame: &Frame, blocks: &Blocks) {
        let Some(inter) = &frame.inter else {
            return;
        };
        if self.cells.is_empty() {
            return;
        }
        let mut spans = [0; 8];
        for (at, reference) in spans[1..].iter_mut().zip(inter.references) {
            *at = span(&frame.sequence, frame.order_hint, reference.order_hint);
        }
        let odd = (1..).step_by(2);
        for (row, line) in odd.clone().zip(self.cells.chunks_exact_mut(self.width)) {
            for (column, sample) in odd.clone().zip(line) {
                if let Some(block) = blocks.written(row, column) {
                    *sample = Sample::of(block.motion(), spans);
                }
            }
        }
    }

    /// One complete source in raster order. A valid source consumes a stamp even when it has no usable motion.
    fn project(&mut self, source: &Kept, distance: i16, sign: i16) -> bool {
        let from = &source.motion;
        if from.width != self.width
            || from.cells.len() != self.cells.len()
            || source.frame.inter.is_none()
        {
            return false;
        }
        if distance.abs() > 31 {
            return true;
        }
        let height = self.cells.len() / self.width;
        for (row, line) in from.cells.chunks_exact(self.width).enumerate() {
            for (column, &sample) in line.iter().enumerate() {
                if !(1..=31).contains(&sample.span) {
                    continue;
                }
                let vector = sample.project(distance * sign);
                if let (Some(y), Some(x)) = (
                    position(row, vector.row, sign, height, 0),
                    position(column, vector.column, sign, self.width, 8),
                ) {
                    self.cells[y * self.width + x] = sample;
                }
            }
        }
        true
    }

    /// Projects LAST conditionally, then up to two of BWDREF, ALTREF2, ALTREF and LAST2 in order.
    pub(super) fn estimate(
        &mut self,
        frame: &Frame,
        inter: &Inter,
        sources: &[Option<Arc<Kept>>; 7],
    ) -> bool {
        let mut damaged = false;
        let mut project = |index: usize, sign| {
            let Some(source) = &sources[index] else {
                return false;
            };
            let distance = frame
                .sequence
                .distance(source.frame.order_hint, frame.order_hint);
            let valid = self.project(source, distance, sign);
            damaged |= valid && source.is_damaged;
            valid
        };
        let last = sources[0]
            .as_ref()
            .and_then(|kept| kept.frame.inter.as_ref());
        if last.is_some_and(|last| last.references[6].order_hint != inter.references[3].order_hint)
        {
            project(0, -1);
        }
        let mut remaining = 2;
        for i in [4, 5, 6] {
            if remaining != 0 && inter.references[i].is_later && project(i, 1) {
                remaining -= 1;
            }
        }
        if remaining != 0 {
            project(1, -1);
        }
        damaged
    }
}

/// Storage checks the distance to the reference, projection the distance back. Exactly half a cycle is
/// negative in both directions, so such a reference wins the storage test but fails the projection test.
fn span(sequence: &crate::Sequence, now: u8, reference: u8) -> u8 {
    if sequence.distance(reference, now) >= 0 {
        return 0;
    }
    u8::try_from(sequence.distance(now, reference)).unwrap_or(u8::MAX)
}

/// Project only within the same 64-row band and at most one more 64-column band to either side.
fn position(start: usize, delta: i16, sign: i16, end: usize, margin: usize) -> Option<usize> {
    let base = start / 8 * 8;
    let at = start.checked_add_signed(isize::from(sign * (delta / 64)))?;
    (at < end && at + margin >= base && at < base + 8 + margin).then_some(at)
}

impl<S: Pixel> Tile<'_, S> {
    /// Samples the projected field within a block and at up to three nearby points in the same 64x64 square.
    pub(super) fn temporal(&self, block: &Block, stack: &mut Stack, inter: &Inter) {
        let field = &self.state.references.projected;
        let distances = stack.references.map(|r| {
            if r == NONE {
                return 0;
            }
            let hint = inter.references[usize::from(r - 1)].order_hint;
            self.frame.sequence.distance(self.frame.order_hint, hint)
        });
        let mut visit = |row: u32, column: u32| {
            if !self.rows.contains(&(row | 1)) || !self.columns.contains(&(column | 1)) {
                return;
            }
            let first = (row, column) == (block.row, block.column);
            if first {
                stack.zero = 1;
            }
            let sample = field.cells[row as usize / 2 * field.width + column as usize / 2];
            if sample.span == 0 {
                return;
            }
            let vectors = distances.map(|d| sample.project(d).lowered(stack.precision));
            if first {
                let different = core::iter::zip(vectors, stack.global)
                    .any(|(a, b)| a.row.abs_diff(b.row) >= 16 || a.column.abs_diff(b.column) >= 16);
                stack.zero = usize::from(different);
            }
            stack.add(vectors, 2);
        };
        let (width, height) = block.size.units();
        let steps = |size: u32| (0..size.min(16)).step_by(if size >= 16 { 4 } else { 2 });
        for y in steps(height) {
            for x in steps(width) {
                visit(block.row + y, block.column + x);
            }
        }
        if (2..16).contains(&width) && (2..16).contains(&height) {
            let bottom = block.row + height;
            let right = block.column + width;
            for (row, column) in [
                (bottom, block.column.wrapping_sub(2)),
                (bottom, right),
                (bottom - 2, right),
            ] {
                if row / 16 == block.row / 16 && column / 16 == block.column / 16 {
                    visit(row, column);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Motion, Sample, Vector, position, span};

    #[test]
    fn the_last_eligible_vector_wins_even_if_it_cannot_be_projected() {
        let mut sequence = (*super::super::tests::widened().sequence).clone();
        sequence.order_hint_bits = 4;
        let spans = [
            0,
            span(&sequence, 1, 15),
            span(&sequence, 1, 9),
            span(&sequence, 1, 2),
            0,
            0,
            0,
            0,
        ];
        let first = Vector {
            row: 4095,
            column: -13,
        };
        let mut pair = Motion {
            references: [1, 2],
            vectors: [first, Vector::ZERO],
            ..Motion::INTRA
        };
        assert!(Sample::of(pair, spans).span > 31);

        // The second vector is outside the storage range, then points to a future frame.
        pair.vectors[1].row = 4096;
        let sample = Sample::of(pair, spans);
        assert_eq!(sample.vector, first);
        assert_eq!(sample.span, 2);
        assert_eq!(
            sample.project(-1),
            Vector {
                row: -2048,
                column: 7
            }
        );
        assert_eq!(
            sample.project(80),
            Vector {
                row: 16383,
                column: -202
            }
        );
        pair.vectors[1].row = 0;
        pair.references[1] = 3;
        assert_eq!(Sample::of(pair, spans).vector, first);
    }

    #[test]
    fn projections_stay_in_the_band_and_on_the_grid() {
        assert_eq!(position(8, -63, 1, 17, 0), Some(8));
        assert_eq!(position(8, -64, 1, 17, 0), None);
        assert_eq!(position(8, -64, 1, 17, 8), Some(7));
        assert_eq!(position(8, 9 * 64, 1, 17, 8), None);
        assert_eq!(position(8, 9 * 64, -1, 17, 8), None);
        assert_eq!(position(15, 8 * 64, 1, 30, 8), Some(23));
        assert_eq!(position(15, 9 * 64, 1, 30, 8), None);
    }
}
