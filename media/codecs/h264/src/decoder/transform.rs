//! Makes samples from the levels of a block (section 8.5): scales them, and transforms them back.

use core::array;
use core::ops::{Add, BitAnd, Shl, Shr, Sub};

use crate::Scaling;

/// What each level is multiplied with (`LevelScale4x4` and `LevelScale8x8`): for each list of [`Scaling`], for the
/// quantizer modulo 6, and for each place in the block, one row after the other.
pub(crate) struct Scales {
    four: [[[i32; 16]; 6]; 6],
    eight: [[[i32; 64]; 6]; 6],
}

/// How the levels of a block are scaled.
#[derive(Clone, Copy)]
pub(crate) struct Scale<'a, const LEN: usize> {
    /// For each place in the block, one row after the other.
    factors: &'a [i32; LEN],

    /// The quantizer divided by 6. It doubles the levels that many times.
    doublings: u32,
}

/// Where each level of a block goes, in the order in which they are stored: its place, one row after the other.
pub(crate) struct Scan {
    /// For blocks of 4x4.
    pub(crate) four: [u8; 16],

    /// For blocks of 8x8.
    pub(crate) eight: [u8; 64],
}

impl Scan {
    /// The one of macroblocks of a frame.
    pub(crate) const FRAME: Self = Self {
        four: ZIGZAG_FOUR,
        eight: ZIGZAG_EIGHT,
    };

    /// The one of macroblocks of a field, which first goes down.
    pub(crate) const FIELD: Self = Self {
        four: [0, 4, 1, 8, 12, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15],
        eight: [
            0, 8, 16, 1, 9, 24, 32, 17, 2, 25, 40, 48, 56, 33, 10, 3, //
            18, 41, 49, 57, 26, 11, 4, 19, 34, 42, 50, 58, 27, 12, 5, 20, //
            35, 43, 51, 59, 28, 13, 6, 21, 36, 44, 52, 60, 29, 14, 22, 37, //
            45, 53, 61, 30, 7, 15, 38, 46, 54, 62, 23, 31, 39, 47, 55, 63,
        ],
    };
}

/// The zigzag scan of a block of 4x4 (figure 8-8), which is also the order of the weights for all of them.
const ZIGZAG_FOUR: [u8; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];

/// The same for a block of 8x8 (table 8-12).
const ZIGZAG_EIGHT: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, //
    12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, //
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, //
    58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// `normAdjust4x4`, for each quantizer modulo 6: where row and column are even, where both are odd, and elsewhere.
const NORM_FOUR: [[i32; 3]; 6] = [
    [10, 16, 13],
    [11, 18, 14],
    [13, 20, 16],
    [14, 23, 18],
    [16, 25, 20],
    [18, 29, 23],
];

/// `normAdjust8x8`, for each quantizer modulo 6, in the order of equation 8-317.
const NORM_EIGHT: [[i32; 6]; 6] = [
    [20, 18, 32, 19, 25, 24],
    [22, 19, 35, 21, 28, 26],
    [26, 23, 42, 24, 33, 31],
    [28, 25, 45, 26, 35, 33],
    [32, 28, 51, 30, 40, 38],
    [36, 32, 58, 34, 46, 43],
];

impl Scales {
    pub(crate) fn new(scaling: &Scaling) -> Self {
        let mut scales = Self {
            four: [[[0; 16]; 6]; 6],
            eight: [[[0; 64]; 6]; 6],
        };
        for (scales, weights) in scales.four.iter_mut().zip(&scaling.four) {
            for (scales, norms) in scales.iter_mut().zip(&NORM_FOUR) {
                for (&place, &weight) in ZIGZAG_FOUR.iter().zip(weights) {
                    let norm = match (place.shr(2_u32).bitand(1), place.bitand(1)) {
                        (0, 0) => norms[0],
                        (1, 1) => norms[1],
                        _ => norms[2],
                    };
                    scales[usize::from(place)] = i32::from(weight) * norm;
                }
            }
        }
        for (scales, weights) in scales.eight.iter_mut().zip(&scaling.eight) {
            for (scales, norms) in scales.iter_mut().zip(&NORM_EIGHT) {
                for (&place, &weight) in ZIGZAG_EIGHT.iter().zip(weights) {
                    let norm = match (place.shr(3_u32).bitand(3), place.bitand(3)) {
                        (0, 0) => norms[0],
                        (1 | 3, 1 | 3) => norms[1],
                        (2, 2) => norms[2],
                        (0, 1 | 3) | (1 | 3, 0) => norms[3],
                        (0, 2) | (2, 0) => norms[4],
                        _ => norms[5],
                    };
                    scales[usize::from(place)] = i32::from(weight) * norm;
                }
            }
        }
        scales
    }

    /// For blocks of 4x4 with this list and quantizer, which counts from 0 on (`qP`).
    pub(crate) fn four(&self, list: usize, quantizer: u8) -> Scale<'_, 16> {
        Scale {
            factors: &self.four[list][usize::from(quantizer % 6)],
            doublings: u32::from(quantizer / 6),
        }
    }

    /// The same for blocks of 8x8.
    pub(crate) fn eight(&self, list: usize, quantizer: u8) -> Scale<'_, 64> {
        Scale {
            factors: &self.eight[list][usize::from(quantizer % 6)],
            doublings: u32::from(quantizer / 6),
        }
    }
}

impl<const LEN: usize> Scale<'_, LEN> {
    /// The level at a place of the block, scaled. The factors stand for this many more halvings than doublings.
    fn scaled(&self, level: i32, place: usize, halvings: u32) -> i32 {
        round_shift(
            level.wrapping_mul(self.factors[place]),
            self.doublings,
            halvings,
        )
    }

    /// The same for a DC level, all of which have the factor of the first place.
    fn scaled_dc(&self, level: i32, halvings: u32) -> i32 {
        self.scaled(level, 0, halvings)
    }
}

impl Scale<'_, 16> {
    /// Equations 8-336 and 8-337.
    pub(crate) fn level(&self, level: i32, place: usize) -> i32 {
        self.scaled(level, place, 4)
    }

    /// The DC levels of all blocks of a macroblock, one row of blocks after the other (section 8.5.10).
    pub(crate) fn luma_dc(&self, levels: [i32; 16]) -> [i32; 16] {
        hadamard_four(levels).map(|level| self.scaled_dc(level, 6))
    }

    /// The DC levels of a plane of color in 4:2:0, for its four blocks (section 8.5.11).
    pub(crate) fn chroma_dc_four(&self, levels: [i32; 4]) -> [i32; 4] {
        // They come from the stream, which has no level that is too large to add a few of them.
        let all = hadamard_two(levels);
        // Halved, but not rounded.
        all.map(|level| {
            level
                .wrapping_mul(self.factors[0])
                .shl(self.doublings)
                .shr(5_u32)
        })
    }

    /// The same in 4:2:2, for four rows of two blocks each, with a scale for a quantizer that is 3 larger.
    pub(crate) fn chroma_dc_eight(&self, levels: [i32; 8]) -> [i32; 8] {
        let mut all = [0; 8];
        let rows = hadamard(into_rows::<8, 4, 2>(levels));
        for (all, Row([left, right])) in all.as_chunks_mut::<2>().0.iter_mut().zip(rows) {
            *all = [left + right, left - right].map(|level| self.scaled_dc(level, 6));
        }
        all
    }
}

impl Scale<'_, 64> {
    /// Equations 8-356 and 8-357.
    pub(crate) fn level(&self, level: i32, place: usize) -> i32 {
        self.scaled(level, place, 6)
    }
}

/// `value` times 2 to the power of `doublings` - `halvings`, rounded.
fn round_shift(value: i32, doublings: u32, halvings: u32) -> i32 {
    if doublings >= halvings {
        value.shl(doublings - halvings)
    } else {
        let halvings = halvings - doublings;
        value.wrapping_add(1_i32.shl(halvings - 1)).shr(halvings)
    }
}

/// One step of a transform for all columns of a block at once, which are the lanes of these rows.
#[derive(Clone, Copy)]
struct Row<const N: usize>([i32; N]);

/// Broken streams can have levels of any size, so what is made of them may wrap around.
impl<const N: usize> Add for Row<N> {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(array::from_fn(|x| self.0[x].wrapping_add(other.0[x])))
    }
}

impl<const N: usize> Sub for Row<N> {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self(array::from_fn(|x| self.0[x].wrapping_sub(other.0[x])))
    }
}

impl<const N: usize> Shr<u32> for Row<N> {
    type Output = Self;

    fn shr(self, count: u32) -> Self {
        Self(self.0.map(|value| value.shr(count)))
    }
}

/// Equation 8-328 for each column: every second one is subtracted, or every second pair, or both.
fn hadamard<const N: usize>([a, b, c, d]: [Row<N>; 4]) -> [Row<N>; 4] {
    [a + b + c + d, a + b - c - d, a - b - c + d, a - b + c - d]
}

/// DC transform of four rows of four blocks. Its inverse is the same up to a scale.
pub(crate) fn hadamard_four(levels: [i32; 16]) -> [i32; 16] {
    let rows = hadamard(transposed(into_rows(levels)));
    from_rows(hadamard(transposed(rows)))
}

/// The same for two rows of two blocks.
pub(crate) fn hadamard_two([a, b, c, d]: [i32; 4]) -> [i32; 4] {
    [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d]
}

/// A block that can be transformed back.
pub(crate) trait Transform {
    /// What is added to the samples that were predicted.
    #[must_use]
    fn back(self) -> Self;
}

impl Transform for [i32; 16] {
    /// Section 8.5.12.2.
    fn back(self) -> Self {
        // Each row first, and then each column.
        let rows = four_back(transposed(into_rows(self)));
        let rows = four_back(transposed(rows));
        from_rows(rows).map(rounded)
    }
}

impl Transform for [i32; 64] {
    /// Section 8.5.13.
    fn back(self) -> Self {
        let rows = eight_back(transposed(into_rows(self)));
        let rows = eight_back(transposed(rows));
        from_rows(rows).map(rounded)
    }
}

/// The last step of both transforms.
fn rounded(value: i32) -> i32 {
    value.wrapping_add(32).shr(6)
}

/// Check the 8-bit limits in 8.5.12.2 before an encoder emits a block.
/// The even and odd intermediates are the half-sum and half-difference
/// of two outputs. If both outputs fit, those intermediates fit too.
pub(crate) fn checked_back(block: [i32; 16]) -> Option<[i32; 16]> {
    if !block.into_iter().all(|v| i16::try_from(v).is_ok()) {
        return None;
    }
    let rows = four_back(transposed(into_rows(block)));
    if !rows
        .iter()
        .all(|row| row.0.into_iter().all(|v| i16::try_from(v).is_ok()))
    {
        return None;
    }
    let result: [i32; 16] = from_rows(four_back(transposed(rows)));
    result
        .into_iter()
        .all(|v| (-32_768..=32_735).contains(&v))
        .then(|| result.map(rounded))
}

/// Each column of a block of 4x4.
fn four_back([a, b, c, d]: [Row<4>; 4]) -> [Row<4>; 4] {
    let even = [a + c, a - c];
    let odd = [b + d.shr(1), b.shr(1) - d];
    [
        even[0] + odd[0],
        even[1] + odd[1],
        even[1] - odd[1],
        even[0] - odd[0],
    ]
}

/// Each column of a block of 8x8.
fn eight_back(d: [Row<8>; 8]) -> [Row<8>; 8] {
    // The even ones are a block of four, with other factors for two of them.
    let even = [
        d[0] + d[4],
        d[0] - d[4],
        d[2].shr(1) - d[6],
        d[2] + d[6].shr(1),
    ];
    let even = [
        even[0] + even[3],
        even[1] + even[2],
        even[1] - even[2],
        even[0] - even[3],
    ];
    let odd = [
        d[5] - d[3] - d[7] - d[7].shr(1),
        d[1] + d[7] - d[3] - d[3].shr(1),
        d[7] - d[1] + d[5] + d[5].shr(1),
        d[3] + d[5] + d[1] + d[1].shr(1),
    ];
    let odd = [
        odd[3] - odd[0].shr(2),
        odd[1].shr(2) - odd[2],
        odd[1] + odd[2].shr(2),
        odd[0] + odd[3].shr(2),
    ];
    [
        even[0] + odd[0],
        even[1] + odd[1],
        even[2] + odd[2],
        even[3] + odd[3],
        even[3] - odd[3],
        even[2] - odd[2],
        even[1] - odd[1],
        even[0] - odd[0],
    ]
}

/// The `ROWS` rows of a block.
fn into_rows<const ALL: usize, const ROWS: usize, const N: usize>(
    all: [i32; ALL],
) -> [Row<N>; ROWS] {
    array::from_fn(|y| Row(array::from_fn(|x| all[y * N + x])))
}

fn from_rows<const ALL: usize, const N: usize>(rows: [Row<N>; N]) -> [i32; ALL] {
    array::from_fn(|index| rows[index / N].0[index % N])
}

fn transposed<const N: usize>(rows: [Row<N>; N]) -> [Row<N>; N] {
    array::from_fn(|y| Row(array::from_fn(|x| rows[x].0[y])))
}
