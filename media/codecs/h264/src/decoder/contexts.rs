//! Contexts, which know how likely each decision of the arithmetic decoder is (section 9.3.1.1).

use core::ops::{BitAnd, BitOr, Shl, Shr};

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

    /// Makes them what they are at the start of a slice with this quantizer that has no references.
    pub(crate) fn start(&mut self, quantizer: i8) {
        let quantizer = i32::from(quantizer.clamp(0, 51));
        for (context, &(slope, offset)) in self.0.iter_mut().zip(&STARTS) {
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

/// For each context, how the start of its state follows from the quantizer (`m` and `n`).
static STARTS: [(i8, i8); 1024] = {
    let mut all = [(0, 0); 1024];
    copy(&mut all, 0, &KINDS);
    copy(&mut all, 60, &OTHERS);

    // Where there are three planes like luma, each has its own contexts, which start like those of luma.
    let mut copies: &[(usize, usize, usize)] = &[
        (460, 85, 12),
        (472, 85, 12),
        (484, 105, 44),
        (528, 105, 44),
        (572, 166, 44),
        (616, 166, 44),
        (660, 402, 15),
        (675, 436, 15),
        (690, 417, 9),
        (699, 451, 9),
        (708, 426, 10),
        (718, 402, 15),
        (733, 436, 15),
        (748, 417, 9),
        (757, 451, 9),
        (766, 426, 10),
        (776, 277, 44),
        (820, 277, 44),
        (864, 338, 44),
        (908, 338, 44),
        (952, 227, 30),
        (982, 227, 30),
    ];
    while let [(to, from, count), rest @ ..] = copies {
        let source = all;
        copy(&mut all, *to, source.split_at(*from).1.split_at(*count).0);
        copies = rest;
    }

    let mut plane = 0;
    while plane < 3 {
        copy(&mut all, 1012 + 4 * plane, &EIGHT_CODED);
        plane += 1;
    }
    all
};

/// Puts `from` at the place `to`.
const fn copy(all: &mut [(i8, i8); 1024], to: usize, from: &[(i8, i8)]) {
    let mut index = 0;
    while index < from.len() {
        all[to + index] = from[index];
        index += 1;
    }
}

/// Those for the kind of a macroblock, from 0 on (table 9-12).
const KINDS: [(i8, i8); 11] = [
    (20, -15),
    (2, 54),
    (3, 74),
    (20, -15),
    (2, 54),
    (3, 74),
    (-28, 127),
    (-23, 104),
    (-6, 53),
    (-1, 54),
    (7, 51),
];

/// Those from 60 to 459 (tables 9-16 to 9-24). Number 276 is for a decision that has no context.
const OTHERS: [(i8, i8); 400] = [
    (0, 41),
    (0, 63),
    (0, 63),
    (0, 63),
    (-9, 83),
    (4, 86),
    (0, 97),
    (-7, 72),
    (13, 41),
    (3, 62),
    (0, 11),
    (1, 55),
    (0, 69),
    (-17, 127),
    (-13, 102),
    (0, 82),
    (-7, 74),
    (-21, 107),
    (-27, 127),
    (-31, 127),
    (-24, 127),
    (-18, 95),
    (-27, 127),
    (-21, 114),
    (-30, 127),
    (-17, 123),
    (-12, 115),
    (-16, 122),
    (-11, 115),
    (-12, 63),
    (-2, 68),
    (-15, 84),
    (-13, 104),
    (-3, 70),
    (-8, 93),
    (-10, 90),
    (-30, 127),
    (-1, 74),
    (-6, 97),
    (-7, 91),
    (-20, 127),
    (-4, 56),
    (-5, 82),
    (-7, 76),
    (-22, 125),
    (-7, 93),
    (-11, 87),
    (-3, 77),
    (-5, 71),
    (-4, 63),
    (-4, 68),
    (-12, 84),
    (-7, 62),
    (-7, 65),
    (8, 61),
    (5, 56),
    (-2, 66),
    (1, 64),
    (0, 61),
    (-2, 78),
    (1, 50),
    (7, 52),
    (10, 35),
    (0, 44),
    (11, 38),
    (1, 45),
    (0, 46),
    (5, 44),
    (31, 17),
    (1, 51),
    (7, 50),
    (28, 19),
    (16, 33),
    (14, 62),
    (-13, 108),
    (-15, 100),
    (-13, 101),
    (-13, 91),
    (-12, 94),
    (-10, 88),
    (-16, 84),
    (-10, 86),
    (-7, 83),
    (-13, 87),
    (-19, 94),
    (1, 70),
    (0, 72),
    (-5, 74),
    (18, 59),
    (-8, 102),
    (-15, 100),
    (0, 95),
    (-4, 75),
    (2, 72),
    (-11, 75),
    (-3, 71),
    (15, 46),
    (-13, 69),
    (0, 62),
    (0, 65),
    (21, 37),
    (-15, 72),
    (9, 57),
    (16, 54),
    (0, 62),
    (12, 72),
    (24, 0),
    (15, 9),
    (8, 25),
    (13, 18),
    (15, 9),
    (13, 19),
    (10, 37),
    (12, 18),
    (6, 29),
    (20, 33),
    (15, 30),
    (4, 45),
    (1, 58),
    (0, 62),
    (7, 61),
    (12, 38),
    (11, 45),
    (15, 39),
    (11, 42),
    (13, 44),
    (16, 45),
    (12, 41),
    (10, 49),
    (30, 34),
    (18, 42),
    (10, 55),
    (17, 51),
    (17, 46),
    (0, 89),
    (26, -19),
    (22, -17),
    (26, -17),
    (30, -25),
    (28, -20),
    (33, -23),
    (37, -27),
    (33, -23),
    (40, -28),
    (38, -17),
    (33, -11),
    (40, -15),
    (41, -6),
    (38, 1),
    (41, 17),
    (30, -6),
    (27, 3),
    (26, 22),
    (37, -16),
    (35, -4),
    (38, -8),
    (38, -3),
    (37, 3),
    (38, 5),
    (42, 0),
    (35, 16),
    (39, 22),
    (14, 48),
    (27, 37),
    (21, 60),
    (12, 68),
    (2, 97),
    (-3, 71),
    (-6, 42),
    (-5, 50),
    (-3, 54),
    (-2, 62),
    (0, 58),
    (1, 63),
    (-2, 72),
    (-1, 74),
    (-9, 91),
    (-5, 67),
    (-5, 27),
    (-3, 39),
    (-2, 44),
    (0, 46),
    (-16, 64),
    (-8, 68),
    (-10, 78),
    (-6, 77),
    (-10, 86),
    (-12, 92),
    (-15, 55),
    (-10, 60),
    (-6, 62),
    (-4, 65),
    (-12, 73),
    (-8, 76),
    (-7, 80),
    (-9, 88),
    (-17, 110),
    (-11, 97),
    (-20, 84),
    (-11, 79),
    (-6, 73),
    (-4, 74),
    (-13, 86),
    (-13, 96),
    (-11, 97),
    (-19, 117),
    (-8, 78),
    (-5, 33),
    (-4, 48),
    (-2, 53),
    (-3, 62),
    (-13, 71),
    (-10, 79),
    (-12, 86),
    (-13, 90),
    (-14, 97),
    (0, 0),
    (-6, 93),
    (-6, 84),
    (-8, 79),
    (0, 66),
    (-1, 71),
    (0, 62),
    (-2, 60),
    (-2, 59),
    (-5, 75),
    (-3, 62),
    (-4, 58),
    (-9, 66),
    (-1, 79),
    (0, 71),
    (3, 68),
    (10, 44),
    (-7, 62),
    (15, 36),
    (14, 40),
    (16, 27),
    (12, 29),
    (1, 44),
    (20, 36),
    (18, 32),
    (5, 42),
    (1, 48),
    (10, 62),
    (17, 46),
    (9, 64),
    (-12, 104),
    (-11, 97),
    (-16, 96),
    (-7, 88),
    (-8, 85),
    (-7, 85),
    (-9, 85),
    (-13, 88),
    (4, 66),
    (-3, 77),
    (-3, 76),
    (-6, 76),
    (10, 58),
    (-1, 76),
    (-1, 83),
    (-7, 99),
    (-14, 95),
    (2, 95),
    (0, 76),
    (-5, 74),
    (0, 70),
    (-11, 75),
    (1, 68),
    (0, 65),
    (-14, 73),
    (3, 62),
    (4, 62),
    (-1, 68),
    (-13, 75),
    (11, 55),
    (5, 64),
    (12, 70),
    (15, 6),
    (6, 19),
    (7, 16),
    (12, 14),
    (18, 13),
    (13, 11),
    (13, 15),
    (15, 16),
    (12, 23),
    (13, 23),
    (15, 20),
    (14, 26),
    (14, 44),
    (17, 40),
    (17, 47),
    (24, 17),
    (21, 21),
    (25, 22),
    (31, 27),
    (22, 29),
    (19, 35),
    (14, 50),
    (10, 57),
    (7, 63),
    (-2, 77),
    (-4, 82),
    (-3, 94),
    (9, 69),
    (-12, 109),
    (36, -35),
    (36, -34),
    (32, -26),
    (37, -30),
    (44, -32),
    (34, -18),
    (34, -15),
    (40, -15),
    (33, -7),
    (35, -5),
    (33, 0),
    (38, 2),
    (33, 13),
    (23, 35),
    (13, 58),
    (29, -3),
    (26, 0),
    (22, 30),
    (31, -7),
    (35, -15),
    (34, -3),
    (34, 3),
    (36, -1),
    (34, 5),
    (32, 11),
    (35, 5),
    (34, 12),
    (39, 11),
    (30, 29),
    (34, 26),
    (29, 39),
    (19, 66),
    (31, 21),
    (31, 31),
    (25, 50),
    (-17, 120),
    (-20, 112),
    (-18, 114),
    (-11, 85),
    (-15, 92),
    (-14, 89),
    (-26, 71),
    (-15, 81),
    (-14, 80),
    (0, 68),
    (-14, 70),
    (-24, 56),
    (-23, 68),
    (-24, 50),
    (-11, 74),
    (23, -13),
    (26, -13),
    (40, -15),
    (49, -14),
    (44, 3),
    (45, 6),
    (44, 34),
    (33, 54),
    (19, 82),
    (-3, 75),
    (-1, 23),
    (1, 34),
    (1, 43),
    (0, 54),
    (-2, 55),
    (0, 61),
    (1, 64),
    (0, 68),
    (-9, 92),
    (-14, 106),
    (-13, 97),
    (-15, 90),
    (-12, 90),
    (-18, 88),
    (-10, 73),
    (-9, 79),
    (-14, 86),
    (-10, 73),
    (-10, 70),
    (-10, 69),
    (-5, 66),
    (-9, 64),
    (-5, 58),
    (2, 59),
    (21, -10),
    (24, -11),
    (28, -8),
    (28, -1),
    (29, 3),
    (29, 9),
    (35, 20),
    (29, 36),
    (14, 67),
];

/// Those for whether a block of 8x8 has any levels (table 9-33).
const EIGHT_CODED: [(i8, i8); 4] = [(-3, 70), (-8, 93), (-10, 90), (-30, 127)];
