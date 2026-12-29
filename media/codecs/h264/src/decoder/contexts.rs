//! Contexts, which know how likely each decision of the arithmetic decoder is (section 9.3.1.1).

use core::ops::{BitAnd, BitOr, Shl, Shr};

use crate::decoder::starts::STARTS;

/// Where the contexts for the levels of a kind of block start (tables 9-34 and 9-40).
pub(crate) struct Residual {
    /// Those for whether it has any (`coded_block_flag`).
    pub(crate) coded: usize,

    /// Those for whether there is one at a place (`significant_coeff_flag`).
    pub(crate) place: usize,

    /// Those for whether it is the last one (`last_significant_coeff_flag`).
    pub(crate) last: usize,

    /// Those for how large it is (`coeff_abs_level_minus1`).
    pub(crate) level: usize,

    /// Which of the contexts for places and for the last level belong to each place but the last one.
    pub(crate) steps: &'static [(u8, u8)],

    /// How many levels over 1 make a difference for how large the next one is.
    pub(crate) most_larger: usize,
}

/// The same for the kinds of block that a plane has.
pub(crate) struct Plane {
    /// The DC levels of a macroblock that is predicted as a whole.
    pub(crate) dc: Residual,

    /// All others of a block of 4x4 in such a macroblock.
    pub(crate) ac: Residual,

    /// A block of 4x4.
    pub(crate) four: Residual,

    /// A block of 8x8.
    pub(crate) eight: Residual,
}

impl Residual {
    const fn new([coded, place, last, level]: [usize; 4], steps: &'static [(u8, u8)]) -> Self {
        Self {
            coded,
            place,
            last,
            level,
            steps,
            most_larger: 4,
        }
    }

    /// For the DC levels of color.
    const fn color_dc(steps: &'static [(u8, u8)]) -> Self {
        Self {
            most_larger: 3,
            ..Self::new([97, 149, 210, 257], steps)
        }
    }
}

impl Plane {
    /// `small` has the first contexts for blocks of up to 16 levels, and `eight` those for blocks of 64.
    const fn new([coded, place, last, level]: [usize; 4], eight: [usize; 4]) -> Self {
        Self {
            dc: Residual::new([coded, place, last, level], &IN_ORDER),
            ac: Residual::new(
                [coded + 4, place + 15, last + 15, level + 10],
                IN_ORDER.split_at(14).0,
            ),
            four: Residual::new([coded + 8, place + 29, last + 29, level + 20], &IN_ORDER),
            eight: Residual::new(eight, &EIGHT),
        }
    }
}

/// Each plane that is stored like luma.
pub(crate) const PLANES: [Plane; 3] = [
    Plane::new([85, 105, 166, 227], [1012, 402, 417, 426]),
    Plane::new([460, 484, 572, 952], [1016, 660, 690, 708]),
    Plane::new([472, 528, 616, 982], [1020, 718, 748, 766]),
];

/// The 4 DC levels of color in 4:2:0.
pub(crate) const COLOR_DC_FOUR: Residual = Residual::color_dc(&[(0, 0), (1, 1), (2, 2)]);

/// The 8 DC levels of color in 4:2:2.
pub(crate) const COLOR_DC_EIGHT: Residual =
    Residual::color_dc(&[(0, 0), (0, 0), (1, 1), (1, 1), (2, 2), (2, 2), (2, 2)]);

/// The other levels of a block of color.
pub(crate) const COLOR_AC: Residual = Residual::new([101, 152, 213, 266], IN_ORDER.split_at(14).0);

/// One context for each place.
const IN_ORDER: [(u8, u8); 15] = {
    let mut all = [(0, 0); 15];
    let mut place = 0;
    while place < 15 {
        all[place as usize] = (place, place);
        place += 1;
    }
    all
};

/// Those for the places of a block of 8x8 that is not interlaced (table 9-43).
const EIGHT: [(u8, u8); 63] = [
    (0, 0),
    (1, 1),
    (2, 1),
    (3, 1),
    (4, 1),
    (5, 1),
    (5, 1),
    (4, 1),
    (4, 1),
    (3, 1),
    (3, 1),
    (4, 1),
    (4, 1),
    (4, 1),
    (5, 1),
    (5, 1),
    (4, 2),
    (4, 2),
    (4, 2),
    (4, 2),
    (3, 2),
    (3, 2),
    (6, 2),
    (7, 2),
    (7, 2),
    (7, 2),
    (8, 2),
    (9, 2),
    (10, 2),
    (9, 2),
    (8, 2),
    (7, 2),
    (7, 3),
    (6, 3),
    (11, 3),
    (12, 3),
    (13, 3),
    (11, 3),
    (6, 3),
    (7, 3),
    (8, 4),
    (9, 4),
    (14, 4),
    (10, 4),
    (9, 4),
    (8, 4),
    (6, 4),
    (11, 4),
    (12, 5),
    (13, 5),
    (11, 5),
    (6, 5),
    (9, 6),
    (14, 6),
    (10, 6),
    (9, 6),
    (11, 7),
    (12, 7),
    (13, 7),
    (11, 7),
    (14, 8),
    (10, 8),
    (12, 8),
];

/// The contexts of a slice. Each of them is the number of its state (`pStateIdx`) times two, and 1 more if 1 is the
/// more likely decision (`valMPS`).
pub(crate) struct Contexts([u8; 1024]);

impl Contexts {
    pub(crate) const fn new() -> Self {
        Self([0; 1024])
    }

    /// Makes them what they are at the start of a slice with this quantizer. `table` is the one that it names if it
    /// depends on others ([`Slice::cabac_table`](crate::Slice::cabac_table)).
    pub(crate) fn start(&mut self, quantizer: i8, table: Option<u8>) {
        let quantizer = i32::from(quantizer.clamp(0, 51));
        let table = table.map_or(0, |table| 1 + usize::from(table));
        for (context, &(slope, offset)) in self.0.iter_mut().zip(&STARTS[table]) {
            let state = (i32::from(slope) * quantizer).shr(4_u32) + i32::from(offset);
            let [state, ..] = state.clamp(1, 126).to_le_bytes();
            *context = if state < 64 {
                (63 - state).shl(1_u32)
            } else {
                (state - 64).shl(1_u32).bitor(1)
            };
        }
    }

    /// The one with this number, of which there are 1024.
    pub(crate) fn get(&mut self, number: usize) -> &mut u8 {
        &mut self.0[number.bitand(1023)]
    }
}
