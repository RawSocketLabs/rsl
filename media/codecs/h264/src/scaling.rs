//! How coarsely each frequency of a block is stored.

use crate::Error;
use crate::bits::Bits;

/// How coarsely each frequency of a block is stored next to the others: 16 is as usual, and more is coarser
/// (`LevelScale` is made of these). All lists are in the order of the zigzag scan for frames, from low frequencies to
/// high ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Scaling {
    /// For blocks of 4x4: Y, Cb and Cr of macroblocks without references, and then the same of those with some.
    pub four: [[u8; 16]; 6],

    /// For blocks of 8x8: Y without references and with some, then the same for Cb and for Cr. The last four count
    /// only for pictures in 4:4:4.
    pub eight: [[u8; 64]; 6],
}

/// What to take instead of the first list of each kind if it is not there (table 7-2). The others take the one before
/// them of their kind.
#[derive(Clone, Copy)]
pub(crate) enum Fallback<'a> {
    /// The lists of the standard (rule set A).
    Default,

    /// Those of the sequence parameter set (rule set B).
    Sequence(&'a Scaling),
}

/// Table 7-3, without references.
const FOUR_INTRA: [u8; 16] = [
    6, 13, 13, 20, 20, 20, 28, 28, 28, 28, 32, 32, 32, 37, 37, 42,
];

/// Table 7-3, with references.
const FOUR_INTER: [u8; 16] = [
    10, 14, 14, 20, 20, 20, 24, 24, 24, 24, 27, 27, 27, 30, 30, 34,
];

/// Table 7-4, without references.
const EIGHT_INTRA: [u8; 64] = [
    6, 10, 10, 13, 11, 13, 16, 16, 16, 16, 18, 18, 18, 18, 18, 23, //
    23, 23, 23, 23, 23, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, //
    27, 27, 27, 27, 29, 29, 29, 29, 29, 29, 29, 31, 31, 31, 31, 31, //
    31, 33, 33, 33, 33, 33, 36, 36, 36, 36, 38, 38, 38, 40, 40, 42,
];

/// Table 7-4, with references.
const EIGHT_INTER: [u8; 64] = [
    9, 13, 13, 15, 13, 15, 17, 17, 17, 17, 19, 19, 19, 19, 19, 21, //
    21, 21, 21, 21, 21, 22, 22, 22, 22, 22, 22, 22, 24, 24, 24, 24, //
    24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, 27, //
    27, 28, 28, 28, 28, 28, 30, 30, 30, 30, 32, 32, 32, 33, 33, 35,
];

impl Scaling {
    /// All frequencies alike, as without any lists.
    pub const FLAT: Self = Self {
        four: [[16; 16]; 6],
        eight: [[16; 64]; 6],
    };

    /// Those of the standard.
    const DEFAULT: Self = Self {
        four: [
            FOUR_INTRA, FOUR_INTRA, FOUR_INTRA, FOUR_INTER, FOUR_INTER, FOUR_INTER,
        ],
        eight: [
            EIGHT_INTRA,
            EIGHT_INTER,
            EIGHT_INTRA,
            EIGHT_INTER,
            EIGHT_INTRA,
            EIGHT_INTER,
        ],
    };

    /// Reads the lists of a parameter set, of which `eights` are for blocks of 8x8.
    pub(crate) fn read(
        bits: &mut Bits<'_>,
        eights: usize,
        fallback: Fallback<'_>,
    ) -> Result<Self, Error> {
        let mut lists = match fallback {
            Fallback::Default => Self::DEFAULT,
            Fallback::Sequence(lists) => *lists,
        };
        for index in 0..6 {
            let before = (index % 3 > 0).then(|| lists.four[index - 1]);
            let default = &Self::DEFAULT.four[index];
            read_list(bits, default, before, &mut lists.four[index])?;
        }
        for index in 0..eights {
            let before = (index >= 2).then(|| lists.eight[index - 2]);
            let default = &Self::DEFAULT.eight[index];
            read_list(bits, default, before, &mut lists.eight[index])?;
        }
        Ok(lists)
    }
}

/// Reads a list if there is one, and else takes the one `before` it if that exists. If not even that does, `list` stays
/// as it is.
fn read_list<const LEN: usize>(
    bits: &mut Bits<'_>,
    default: &[u8; LEN],
    before: Option<[u8; LEN]>,
    list: &mut [u8; LEN],
) -> Result<(), Error> {
    if !bits.flag()? {
        if let Some(before) = before {
            *list = before;
        }
        return Ok(());
    }
    // Section 7.3.2.1.1.1: each is told by how it differs from the one before it, modulo 256. A 0 ends the list, and
    // the rest is the same as the last one.
    let mut previous = 8_u8;
    for index in 0..LEN {
        let change = bits.signed_in(i8::MIN, i8::MAX, "delta_scale")?;
        let scale = previous.wrapping_add_signed(change);
        if scale == 0 {
            if index == 0 {
                *list = *default;
            } else {
                list[index..].fill(previous);
            }
            return Ok(());
        }
        list[index] = scale;
        previous = scale;
    }
    Ok(())
}
