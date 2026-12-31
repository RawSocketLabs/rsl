//! One short-term reference and one quarter-sample motion vector per macroblock.

use core::ops::Shl;
use media_picture::Frame;

use super::prediction::{Modes, Place, Samples};
use crate::decoder::compensate::{Area, Margin, Rows, Taken};
use crate::decoder::motion::{Around, Block, Motion, Vector};

/// The reference frame and the motion of the nearest row of macroblocks.
pub(super) struct Reference<'a> {
    pub(super) frame: &'a Frame<u8>,

    /// Updated left to right, one macroblock at a time.
    pub(super) row: &'a mut [Motion],

    /// Upper-left neighbor displaced by the last update.
    pub(super) corner: Motion,
}

/// The prediction whose error will be coded.
pub(super) enum Prediction {
    /// The macroblock is predicted within this picture.
    Intra(Modes),

    /// A single 16×16 partition uses reference 0.
    Inter {
        /// Motion vector difference, in quarter luma samples.
        delta: Vector,

        /// The inferred P skip vector gives this very prediction.
        can_skip: bool,
    },
}

/// A motion search for one macroblock.
struct Search<'a> {
    frame: &'a Frame<u8>,
    samples: &'a Samples,
    place: Place,

    /// The decoder's prediction for the vector of the whole macroblock.
    expected: Vector,

    /// The vector inferred if no motion or residual is sent.
    skipped: Vector,

    /// Cost of one coded bit in units of absolute error.
    price: u32,

    /// Best vector so far and its cost including the bits for motion.
    best: Vector,
    cost: u32,
}

impl Reference<'_> {
    /// The decoder specifies the median predictor and the exception
    /// for P skip. Its inputs include previously chosen intra neighbors.
    pub(super) fn choose(
        &mut self,
        samples: &Samples,
        place: Place,
        current: &mut Frame<u8>,
        intra: Modes,
        qp: u8,
    ) -> Prediction {
        let Place { x, y } = place;
        let above = &self.row[x];
        let around = Around::new([
            x.checked_sub(1).map(|i| &self.row[i]),
            (y != 0).then_some(above),
            (x != 0 && y != 0).then_some(&self.corner),
            self.row.get(x + 1).filter(|_| y != 0),
        ]);
        self.corner = *above;
        let mut search = Search {
            frame: self.frame,
            samples,
            place,
            expected: around.expected(Block::WHOLE, 0, None),
            skipped: around.skipped(),
            price: 1_u32.shl(qp.saturating_sub(12) / 6),
            best: Vector::default(),
            cost: u32::MAX,
        };
        search.find();
        let mut motion = Motion::NONE;
        let mode = if search.use_inter(current, intra.error) {
            motion.set(Block::WHOLE, 0, 0, search.best);
            Prediction::Inter {
                delta: search.best - search.expected,
                can_skip: search.best == search.skipped,
            }
        } else {
            Prediction::Intra(intra)
        };
        self.row[x] = motion;
        mode
    }
}

impl Search<'_> {
    /// Start with skip, the spatial predictor and zero. Search at
    /// successively finer spacings, down to a quarter of a sample.
    fn find(&mut self) {
        self.try_vector(self.skipped);
        for v in [self.expected, Vector::default()] {
            if v != self.best {
                self.try_vector(v);
            }
        }
        for step in [32, 16, 8, 4, 2, 1] {
            if self.cost <= self.price * 2 {
                break;
            }
            let mut center = self.best;
            if step >= 4 {
                // A fractional predictor need not put the integer search on a fractional grid.
                center.x = center.x.div_euclid(4) * 4;
                center.y = center.y.div_euclid(4) * 4;
                if center != self.best {
                    self.try_vector(center);
                }
            }
            for (x, y) in [(0, -step), (-step, 0), (step, 0), (0, step)] {
                self.try_vector(center + Vector { x, y });
            }
        }
    }

    /// Signed Exp-Golomb length of a motion vector difference component.
    fn length(value: i16) -> u32 {
        let code = 2 * u32::from(value.unsigned_abs()) + u32::from(value <= 0);
        1 + 2 * code.ilog2()
    }

    fn try_vector(&mut self, v: Vector) {
        // Sixteen luma samples in either direction is within every level.
        if v.x.unsigned_abs() > 64 || v.y.unsigned_abs() > 64 {
            return;
        }
        let delta = v - self.expected;
        let bits = if v == self.skipped {
            1
        } else {
            Self::length(delta.x) + Self::length(delta.y) + 2
        };
        let mut cost = self.price * bits;
        if cost >= self.cost {
            return;
        }
        let block = self.predicted(v, 0);
        for (input, row) in self.samples.luma.as_chunks::<16>().0.iter().zip(&block) {
            cost += Self::error(input, row);
            if cost >= self.cost {
                return;
            }
        }
        self.cost = cost;
        self.best = v;
    }

    /// Try both color planes before committing to motion prediction.
    /// The spatial prediction remains intact if that was cheaper.
    fn use_inter(&self, frame: &mut Frame<u8>, intra: u32) -> bool {
        let limit = intra + 10 * self.price;
        if self.cost > limit {
            return false;
        }
        let colors = [self.predicted(self.best, 1), self.predicted(self.best, 2)];
        let mut cost = self.cost;
        for (input, plane) in self.samples.color.iter().zip(&colors) {
            for (original, row) in input.as_chunks::<8>().0.iter().zip(plane) {
                cost += Self::error(original, &row[..8]);
            }
        }
        if cost > limit {
            return false;
        }
        let luma = self.predicted(self.best, 0);
        for (i, plane) in [&luma, &colors[0], &colors[1]].into_iter().enumerate() {
            let (canvas, at) = self.place.canvas(frame, i);
            let side = if i == 0 { 16 } else { 8 };
            let output = canvas.samples[at..].chunks_mut(canvas.stride);
            for (row, samples) in output.zip(plane).take(side) {
                row[..side].copy_from_slice(&samples[..side]);
            }
        }
        true
    }

    fn error(a: &[u8], b: &[u8]) -> u32 {
        a.iter()
            .zip(b)
            .map(|(&x, &y)| u32::from(x.abs_diff(y)))
            .sum()
    }

    /// Use the decoder's six-tap luma filter and bilinear chroma interpolation.
    fn predicted(&self, v: Vector, index: usize) -> Taken<u8> {
        let plane = self.frame.stored(index);
        let rows = Rows::new(&plane, None);
        let (side, step, margin) = if index == 0 {
            (16, 4, Margin::SIX)
        } else {
            (8, 8, Margin::TWO)
        };
        let axes = [(self.place.x, v.x), (self.place.y, v.y)];
        let at = axes.map(|(p, mv)| {
            i32::try_from(p * side).expect("bounded by MaxFS") + i32::from(mv.div_euclid(step))
        });
        let fraction = axes.map(|(_, mv)| mv.rem_euclid(step).to_le_bytes()[0]);
        let mut room = [[0; 21]; 21];
        let mut result = [[0; 16]; 16];
        let area = Area::new(&rows, at, [side; 2], margin, 255, &mut room);
        if index == 0 {
            area.luma(&mut result, [side; 2], fraction);
        } else {
            area.color(&mut result, [side; 2], fraction);
        }
        result
    }
}
