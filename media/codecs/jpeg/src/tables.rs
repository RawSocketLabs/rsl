//! How coarse the numbers of a file are, and their order.

use core::array;
use core::ops::Shl;

use crate::transform::{Block, FINE};

/// The row and column of each number of a block in the order that they are written in: diagonally, from the slowest waves
/// to the fastest (figure A.6).
const ORDER: [(usize, usize); 64] = order();

/// The same with the numbers of a block in one row, from left to right and top to bottom.
pub(crate) const PLACES: [u8; 64] = places();

/// Steps for brightness that fit what the eye sees (table K.1).
const BRIGHTNESS: [[u8; 8]; 8] = [
    [16, 11, 10, 16, 24, 40, 51, 61],
    [12, 12, 14, 19, 26, 58, 60, 55],
    [14, 13, 16, 24, 40, 57, 69, 56],
    [14, 17, 22, 29, 51, 87, 80, 62],
    [18, 22, 37, 56, 68, 109, 103, 77],
    [24, 35, 55, 64, 81, 104, 113, 92],
    [49, 64, 78, 87, 103, 121, 120, 101],
    [72, 92, 95, 98, 112, 100, 103, 99],
];

/// The same for color (table K.2).
const COLOR: [[u8; 8]; 8] = [
    [17, 18, 24, 47, 99, 99, 99, 99],
    [18, 21, 26, 66, 99, 99, 99, 99],
    [24, 26, 56, 99, 99, 99, 99, 99],
    [47, 66, 99, 99, 99, 99, 99, 99],
    [99, 99, 99, 99, 99, 99, 99, 99],
    [99, 99, 99, 99, 99, 99, 99, 99],
    [99, 99, 99, 99, 99, 99, 99, 99],
    [99, 99, 99, 99, 99, 99, 99, 99],
];

/// How large the steps are in which a block's numbers are written, in [`ORDER`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct Steps([u8; 64]);

impl Steps {
    /// Those for brightness and those for color.
    ///
    /// The scale from 1 to 100 is that of the Independent JPEG Group's library, which most programs have. The tables are
    /// for 50, and the steps are half as large at 75, and twice as large at 25.
    pub(crate) fn new(quality: u8) -> [Self; 2] {
        let quality = u32::from(quality.clamp(1, 100));
        let percent = if quality < 50 {
            5000 / quality
        } else {
            200 - 2 * quality
        };
        [BRIGHTNESS, COLOR].map(|table| {
            let step = |(row, column): (usize, usize)| {
                let step = (u32::from(table[row][column]) * percent + 50) / 100;
                u8::try_from(step.max(1)).unwrap_or(u8::MAX)
            };
            Self(ORDER.map(step))
        })
    }

    /// As a file has them.
    pub(crate) const fn bytes(&self) -> &[u8; 64] {
        &self.0
    }

    /// How many steps each number of a block is, to the nearest one, in [`ORDER`].
    pub(crate) fn count(&self, waves: &Block) -> [i32; 64] {
        array::from_fn(|index| {
            let (row, column) = ORDER[index];
            let wave = waves[row][column];
            let step = i32::from(self.0[index]).shl(FINE);
            (wave + wave.signum() * step / 2) / step
        })
    }
}

/// Makes [`ORDER`].
const fn order() -> [(usize, usize); 64] {
    let mut order = [(0, 0); 64];
    let mut index = 0;
    let mut sum = 0;
    while sum < 15 {
        // Each diagonal goes the other way than the one before it.
        let mut place = 0;
        while place <= sum {
            let (row, column) = if sum % 2 == 0 {
                (sum - place, place)
            } else {
                (place, sum - place)
            };
            if row < 8 && column < 8 {
                order[index] = (row, column);
                index += 1;
            }
            place += 1;
        }
        sum += 1;
    }
    order
}

/// Makes [`PLACES`].
#[expect(clippy::cast_possible_truncation, reason = "none is over 63")]
const fn places() -> [u8; 64] {
    let mut places = [0; 64];
    let mut index = 0;
    while index < 64 {
        let (row, column) = ORDER[index];
        places[index] = (8 * row + column) as u8;
        index += 1;
    }
    places
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_is_that_of_figure_a_6() {
        let mut places = [[0; 8]; 8];
        for (place, (row, column)) in ORDER.into_iter().enumerate() {
            places[row][column] = place;
        }
        assert_eq!(places[0], [0, 1, 5, 6, 14, 15, 27, 28]);
        assert_eq!(places[1], [2, 4, 7, 13, 16, 26, 29, 42]);
        assert_eq!(places[7], [35, 36, 48, 49, 57, 58, 62, 63]);
    }

    #[test]
    fn numbers_are_rounded_to_the_nearest_step() {
        let steps = Steps([5; 64]);
        let counts = |wave: i32| steps.count(&[[wave; 8]; 8])[0];
        let one = 1.shl(FINE);
        for (wave, count) in [(0, 0), (39, 0), (40, 1), (5 * one, 1), (119, 1), (120, 2)] {
            assert_eq!(counts(wave), count, "{wave}");
            assert_eq!(counts(-wave), -count, "-{wave}");
        }
    }
}
