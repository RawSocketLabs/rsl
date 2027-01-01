//! How large the steps are in which the values of transforms are counted (section 7.12).

use core::cmp::Ordering;
use core::ops::{BitAnd, Shl, Shr};

use crate::frame::Quantizer;
use crate::tile::size::TransformSize;
use crate::tile::tables::{AC_STEPS, DC_STEPS};
use crate::tile::transform::{TransformKind, Wave};

/// How many levels of matrices there are. One more means that there is no matrix.
const LEVELS: u8 = 15;

/// How many weights there are in the matrix for squares, and in the one for transforms that are wider than high.
const WEIGHTS: (usize, usize) = (32 * 32, 32 * 16);

/// The weights of the values (`Quantizer_Matrix`): for each level, first those of brightness and then those of color, a
/// matrix of 32 rows of 32 and one of 16 rows of 32. All others are parts of these. `media/scripts/av1tables.py` writes the
/// file.
static MATRICES: &[u8; LEVELS as usize * 2 * (WEIGHTS.0 + WEIGHTS.1)] =
    include_bytes!("matrices.bin");

/// The steps for a plane of a block.
#[derive(Clone, Copy, Debug)]
pub(super) struct Steps {
    /// That of the first value, which is the mean.
    dc: i32,

    /// That of all others.
    ac: i32,

    /// The matrices that make some of them larger than others.
    matrices: Option<&'static [u8]>,

    /// How many bits the samples have.
    bits: u32,
}

impl Steps {
    /// Those at an index in the list of steps. A block that loses nothing uses no matrix.
    pub(super) fn new(
        quantizer: &Quantizer,
        index: u8,
        plane: usize,
        bits: u8,
        is_lossless: bool,
    ) -> Self {
        let (dc, ac) = match plane {
            0 => (quantizer.luma_dc, 0),
            1 => (quantizer.u_dc, quantizer.u_ac),
            _ => (quantizer.v_dc, quantizer.v_ac),
        };
        let depth = usize::from(bits - 8) / 2;
        let step = |steps: &[[u16; 256]; 3], change: i8| {
            steps[depth][usize::from(index.saturating_add_signed(change))].into()
        };
        let level = quantizer.matrices.map(|levels| levels[plane]);
        let level = level.filter(|&level| level < LEVELS && !is_lossless);
        Self {
            dc: step(&DC_STEPS, dc),
            ac: step(&AC_STEPS, ac),
            matrices: level.map(|level| {
                let size = WEIGHTS.0 + WEIGHTS.1;
                let start = size * (2 * usize::from(level) + usize::from(plane > 0));
                &MATRICES[start..start + size]
            }),
            bits: bits.into(),
        }
    }

    /// Multiplies the values of a transform with their steps, where `order` has the places of those that may not be 0. Says
    /// how many rows have any.
    pub(super) fn undo(
        &self,
        values: &mut [i32],
        order: &[u16],
        size: TransformSize,
        kind: TransformKind,
    ) -> usize {
        let coded = size.coded();
        let (across, down) = coded.logs();
        // Large transforms have larger values, so these are counted in smaller steps.
        let (whole_across, whole_down) = size.logs();
        let finer = match whole_across + whole_down {
            ..=4 => 0_u32,
            5 | 6 => 1,
            _ => 2,
        };
        let is_flat = kind.down == Wave::Identity || kind.across == Wave::Identity;
        let matrices = self.matrices.filter(|_| !is_flat);
        let most = 1_i32.shl(7 + self.bits) - 1;
        let mut last = 0;
        for &place in order {
            let place = usize::from(place);
            last = last.max(place);
            let mut step = if place == 0 { self.dc } else { self.ac };
            if let Some(matrices) = matrices {
                let (row, column) = (place.shr(across + 2), place % 4_usize.shl(across));
                let weight = weight(matrices, (across, down), (row, column));
                step = (step * i32::from(weight) + 16).shr(5_u32);
            }
            let value = values[place];

            // Section 7.12.3 keeps the low 24 bits of the magnitude. A signed product can overflow and change sign.
            let product = value.unsigned_abs().wrapping_mul(step.unsigned_abs());
            let product = product.bitand(0xFF_FFFF).shr(finer).cast_signed();
            values[place] = if value < 0 {
                (-product).max(-most - 1)
            } else {
                product.min(most)
            };
        }
        last.shr(across + 2) + 1
    }
}

/// The weight of a value. `size` has the logarithms of the width and the height in units of 4 samples.
fn weight(matrices: &[u8], size: (u8, u8), (row, column): (usize, usize)) -> u8 {
    let (across, down) = size;
    // The matrix for high transforms is that for wide ones with rows and columns swapped.
    let (start, high, size, (row, column)) = match across.cmp(&down) {
        Ordering::Equal => (0, 3, size, (row, column)),
        Ordering::Greater => (WEIGHTS.0, 2, size, (row, column)),
        Ordering::Less => (WEIGHTS.0, 2, (down, across), (column, row)),
    };
    // Where in the matrix the weight is if only one of 2^`less` rows or columns is used.
    let whole = |place: usize, less: u8| {
        let step = 1_usize.shl(less);
        place * step + (step / 2).saturating_sub(1)
    };
    let row = whole(row, high - size.1);
    matrices[start + 32 * row + whole(column, 3 - size.0)]
}

#[cfg(test)]
mod tests {
    use super::Steps;
    use crate::tile::size::TransformSize;
    use crate::tile::transform::{TransformKind, Wave};

    /// Section 7.12.3 drops all but 24 bits of a product, and only then divides it and limits it to one bit more than the
    /// samples have and 8 more. Values like these are so rare in random streams that the clips have none.
    #[test]
    fn products_are_cut_off_before_they_are_limited() {
        let steps = Steps {
            dc: 1000,
            ac: 1024,
            matrices: None,
            bits: 8,
        };
        let kind = TransformKind {
            down: Wave::Cosine,
            across: Wave::Cosine,
        };
        let undo = |values: [i32; 5], size: TransformSize| {
            let mut all = [0; 32 * 32];
            all[..5].copy_from_slice(&values);
            steps.undo(&mut all, &[0, 1, 2, 3, 4], size, kind);
            [all[0], all[1], all[2], all[3], all[4]]
        };
        // 2^14 steps of 1024 are 2^24.
        let values = [-3, 0x4001, -0x4002, 40, -40];
        let small = undo(values, TransformSize::T8x8);
        assert_eq!(small, [-3000, 1024, -2048, 32767, -32768]);
        let large = undo(values, TransformSize::T32x32);
        assert_eq!(large, [-1500, 512, -1024, 20480, -20480]);
        let largest = undo(values, TransformSize::T64x64);
        assert_eq!(largest, [-750, 256, -512, 10240, -10240]);
    }
}
