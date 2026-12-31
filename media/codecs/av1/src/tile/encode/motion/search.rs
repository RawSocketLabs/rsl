//! Find an integer luma displacement for one block. The rate penalty
//! favors a still block or a vector already predicted by its neighbors.

use core::array;

use media_picture::Plane;

use crate::tile::motion::Vector;
use crate::tile::tables::AC_STEPS;

/// A new vector needs the joint (3), one sign, class and fraction
/// (3), and at least two magnitude bits in our rate estimate. After
/// testing zero and the prediction, ties cannot improve the result.
const MIN_NEW: u32 = 8;

/// The reference candidate and its cost in absolute sample differences.
struct Search<'a> {
    /// Current luma block, with the last visible sample extended at the edge.
    source: [[u8; 8]; 8],

    /// Visible luma plane of the previous reconstruction.
    reference: Plane<'a, u8>,

    /// Top-left sample of the current block.
    origin: (usize, usize),

    /// First spatial motion candidate.
    predicted: Vector,

    /// Approximate cost of signaling one bit in absolute sample differences.
    /// Keep it low until the AC step reaches 128 (16 levels per pixel on
    /// a normalized transform), then raise it as residuals become cheaper.
    weight: u32,

    /// Cheapest displacement found so far.
    best: Vector,

    /// Absolute sample differences plus a penalty for signaling the displacement.
    cost: u32,
}

/// Estimate a pan once per tile with a full search on one central block.
/// Even on a highly textured picture, every other block can now try this
/// displacement without walking over local minima to get there first.
pub(super) fn pan(
    source: Plane<'_, u8>,
    reference: Plane<'_, u8>,
    x: usize,
    quantizer: u8,
) -> Vector {
    if source.width() < 96 || source.height() < 64 {
        return Vector::ZERO;
    }
    let mut search = Search::new(
        source,
        reference,
        (x, source.height() / 16),
        Vector::ZERO,
        quantizer,
    );
    if search.cost > MIN_NEW * search.weight {
        for row in -16..=16 {
            for column in -16..=16 {
                search.try_vector(Vector {
                    row: row * 8,
                    column: column * 8,
                });
            }
        }
    }
    search.best
}

/// Try zero, the spatial prediction and the pan first. Refine on successively
/// smaller grids, staying inside the decoder's unclamped motion margin.
pub(super) fn find(
    source: Plane<'_, u8>,
    reference: Plane<'_, u8>,
    at: (usize, usize),
    predicted: Vector,
    pan: Vector,
    quantizer: u8,
) -> Vector {
    let mut search = Search::new(source, reference, at, predicted, quantizer);
    if predicted != Vector::ZERO {
        search.try_vector(predicted);
    }
    if pan != Vector::ZERO && pan != predicted {
        search.try_vector(pan);
    }
    for step in [8, 4, 2, 1] {
        if search.cost <= MIN_NEW * search.weight {
            break;
        }
        let center = search.best;
        for dr in [-step, 0, step] {
            for dc in [-step, 0, step] {
                if (dr, dc) != (0, 0) {
                    search.try_vector(Vector {
                        row: center.row + dr * 8,
                        column: center.column + dc * 8,
                    });
                }
            }
        }
    }
    search.best
}

impl<'a> Search<'a> {
    fn new(
        source: Plane<'_, u8>,
        reference: Plane<'a, u8>,
        (x, y): (usize, usize),
        predicted: Vector,
        quantizer: u8,
    ) -> Self {
        let block = array::from_fn(|j| {
            let row = source.row((8 * y + j).min(source.height() - 1));
            array::from_fn(|i| row[(8 * x + i).min(row.len() - 1)])
        });
        let mut search = Search {
            source: block,
            reference,
            origin: (8 * x, 8 * y),
            predicted,
            weight: 1 + u32::from(AC_STEPS[0][usize::from(quantizer)]) / 128,
            best: Vector::ZERO,
            cost: u32::MAX,
        };
        search.try_vector(Vector::ZERO);
        search
    }

    /// Most blocks lie wholly within the reference. Only those along an
    /// edge need to clamp the coordinate of each sample.
    fn try_vector(&mut self, vector: Vector) {
        if vector.row.unsigned_abs() > 16 * 8 || vector.column.unsigned_abs() > 16 * 8 {
            return;
        }
        let mut cost = self.penalty(vector);
        if cost >= self.cost {
            return;
        }
        let (x, y) = self.origin;
        let dx = isize::from(vector.column / 8);
        let dy = isize::from(vector.row / 8);
        let left = x
            .checked_add_signed(dx)
            .filter(|&start| start + 8 <= self.reference.width());
        let last = self.reference.height() - 1;
        for (j, row) in self.source.iter().enumerate() {
            let from = self
                .reference
                .row((y + j).saturating_add_signed(dy).min(last));
            if let Some(left) = left {
                let samples = &from[left..left + 8];
                for i in 0..8 {
                    cost += u32::from(row[i].abs_diff(samples[i]));
                }
            } else {
                for (i, &value) in row.iter().enumerate() {
                    let at = (x + i).saturating_add_signed(dx).min(from.len() - 1);
                    cost += u32::from(value.abs_diff(from[at]));
                }
            }
            if cost >= self.cost {
                return;
            }
        }
        self.cost = cost;
        self.best = vector;
    }

    fn penalty(&self, vector: Vector) -> u32 {
        if vector == Vector::ZERO {
            return 0;
        }
        if vector == self.predicted {
            return self.weight;
        }
        let bits = |value: i16| {
            if value == 0 {
                0
            } else {
                3 + 2 * (value.unsigned_abs() / 8).bit_width()
            }
        };
        let row = bits(vector.row - self.predicted.row);
        let column = bits(vector.column - self.predicted.column);
        self.weight * (3 + row + column)
    }
}
