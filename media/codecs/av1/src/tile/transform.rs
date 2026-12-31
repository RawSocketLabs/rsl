//! The kinds of transforms, and in which order their values come.

use crate::tile::block::Mode;
use crate::tile::size::TransformSize;

/// What a transform does with the values in one direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Wave {
    /// It takes them as parts of cosine waves.
    Cosine,

    /// It takes them as parts of sine waves, which are small at the start and large at the end.
    Sine,

    /// The same the other way around.
    FlippedSine,

    /// It leaves them as they are.
    Identity,
}

/// The kind of a transform (`TxType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TransformKind {
    /// What it does with columns, which is the first half of the names in the standard.
    pub(super) down: Wave,

    /// What it does with rows.
    pub(super) across: Wave,
}

/// Which way a transform goes (`get_tx_class`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Direction {
    /// Both ways, or neither.
    Both,

    /// Only along columns.
    Down,

    /// Only along rows.
    Across,
}

/// The kinds of transforms available for this prediction and size (`get_tx_set`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    /// Only [`TransformKind::COSINES`], so there is nothing to choose.
    One,

    /// Cosines or no change (`TX_SET_INTER_3`).
    Two,

    /// Five of them (`TX_SET_INTRA_2`).
    Five,

    /// Seven of them (`TX_SET_INTRA_1`).
    Seven,

    /// All but the one-dimensional sine transforms (`TX_SET_INTER_2`).
    Twelve,

    /// All transforms (`TX_SET_INTER_1`).
    Sixteen,
}

impl TransformKind {
    /// The usual one (`DCT_DCT`).
    pub(super) const COSINES: Self = Self::new(Wave::Cosine, Wave::Cosine);

    /// The kinds to choose from, in the order of the numbers in the stream.
    const SEVEN: [Self; 7] = [
        Self::new(Wave::Identity, Wave::Identity),
        Self::COSINES,
        Self::new(Wave::Cosine, Wave::Identity),
        Self::new(Wave::Identity, Wave::Cosine),
        Self::new(Wave::Sine, Wave::Sine),
        Self::new(Wave::Sine, Wave::Cosine),
        Self::new(Wave::Cosine, Wave::Sine),
    ];

    /// The same if there are only five.
    const FIVE: [Self; 5] = [
        Self::new(Wave::Identity, Wave::Identity),
        Self::COSINES,
        Self::new(Wave::Sine, Wave::Sine),
        Self::new(Wave::Sine, Wave::Cosine),
        Self::new(Wave::Cosine, Wave::Sine),
    ];

    /// The order after motion prediction (`Tx_Type_Inter_Inv_Set3`).
    const TWO: [Self; 2] = [Self::new(Wave::Identity, Wave::Identity), Self::COSINES];

    /// The twelve choices with the shorter side of 16 samples.
    const TWELVE: [Self; 12] = [
        Self::TWO[0],
        Self::new(Wave::Cosine, Wave::Identity),
        Self::new(Wave::Identity, Wave::Cosine),
        Self::COSINES,
        Self::new(Wave::Sine, Wave::Cosine),
        Self::new(Wave::Cosine, Wave::Sine),
        Self::new(Wave::FlippedSine, Wave::Cosine),
        Self::new(Wave::Cosine, Wave::FlippedSine),
        Self::new(Wave::Sine, Wave::Sine),
        Self::new(Wave::FlippedSine, Wave::FlippedSine),
        Self::new(Wave::Sine, Wave::FlippedSine),
        Self::new(Wave::FlippedSine, Wave::Sine),
    ];

    /// The full set inserts four one-dimensional transforms just before the first two-dimensional one.
    const SIXTEEN: [Self; 16] = [
        Self::TWELVE[0],
        Self::TWELVE[1],
        Self::TWELVE[2],
        Self::new(Wave::Sine, Wave::Identity),
        Self::new(Wave::Identity, Wave::Sine),
        Self::new(Wave::FlippedSine, Wave::Identity),
        Self::new(Wave::Identity, Wave::FlippedSine),
        Self::TWELVE[3],
        Self::TWELVE[4],
        Self::TWELVE[5],
        Self::TWELVE[6],
        Self::TWELVE[7],
        Self::TWELVE[8],
        Self::TWELVE[9],
        Self::TWELVE[10],
        Self::TWELVE[11],
    ];

    const fn new(down: Wave, across: Wave) -> Self {
        Self { down, across }
    }

    /// The kind that suits a prediction, which color planes have (`Mode_To_Txfm`). It depends on where the samples are
    /// that the prediction was made from, as it is best near them.
    pub(super) const fn of(mode: Mode) -> Self {
        let (down, across) = match mode {
            Mode::Dc | Mode::D45 | Mode::Luma => (Wave::Cosine, Wave::Cosine),
            Mode::Vertical | Mode::D113 | Mode::D67 | Mode::SmoothVertical => {
                (Wave::Sine, Wave::Cosine)
            }
            Mode::Horizontal | Mode::D157 | Mode::D203 | Mode::SmoothHorizontal => {
                (Wave::Cosine, Wave::Sine)
            }
            Mode::D135 | Mode::Smooth | Mode::Paeth => (Wave::Sine, Wave::Sine),
        };
        Self::new(down, across)
    }

    /// Which way it goes.
    pub(super) fn direction(self) -> Direction {
        match (self.down, self.across) {
            (Wave::Identity, Wave::Identity) => Direction::Both,
            (_, Wave::Identity) => Direction::Down,
            (Wave::Identity, _) => Direction::Across,
            _ => Direction::Both,
        }
    }
}

impl Choice {
    /// The choice for a transform of this size. A frame can say that there are fewer kinds (`reduced_tx_set`).
    pub(super) fn new(size: TransformSize, has_fewer: bool, is_inter: bool) -> Self {
        if size.longest() > 3 {
            Self::One
        } else if is_inter {
            if has_fewer || size.longest() == 3 {
                Self::Two
            } else if size.shortest() == 2 {
                Self::Twelve
            } else {
                Self::Sixteen
            }
        } else if size.longest() == 3 {
            Self::One
        } else if has_fewer || size.shortest() == 2 {
            Self::Five
        } else {
            Self::Seven
        }
    }

    /// The kinds to choose from.
    pub(super) const fn kinds(self) -> &'static [TransformKind] {
        match self {
            Self::One => &[TransformKind::COSINES],
            Self::Two => &TransformKind::TWO,
            Self::Five => &TransformKind::FIVE,
            Self::Seven => &TransformKind::SEVEN,
            Self::Twelve => &TransformKind::TWELVE,
            Self::Sixteen => &TransformKind::SIXTEEN,
        }
    }
}

/// How many values a transform has that goes in one direction only, at most 16 each way.
const MOST_IN_LINES: usize = 256;

/// The places of the values row by row.
static ROWS: [u16; MOST_IN_LINES] = lines(1, MOST_IN_LINES);

/// The places of the values column by column, for each width and height up to 16.
static COLUMNS: [[[u16; MOST_IN_LINES]; 3]; 3] = {
    let mut all = [[[0; MOST_IN_LINES]; 3]; 3];
    let mut across = 0;
    while across < 3 {
        let mut down = 0;
        while down < 3 {
            all[across][down] = lines(4 << across, 4 << down);
            down += 1;
        }
        across += 1;
    }
    all
};

/// The places in the order of columns that have `height` values, in rows of `width`.
const fn lines(width: usize, height: usize) -> [u16; MOST_IN_LINES] {
    let mut order = [0; MOST_IN_LINES];
    let mut at = 0;
    while at < width * height {
        order[at] = place(at % height, at / height, width);
        at += 1;
    }
    order
}

/// The number of a value.
#[expect(clippy::cast_possible_truncation, reason = "there are at most 1024")]
const fn place(row: usize, column: usize, width: usize) -> u16 {
    (row * width + column) as u16
}

/// The places of the values from one diagonal to the next, starting at the mean.
///
/// Those of a transform that is higher than wide start at the top right end of each diagonal, those of a wide one at the
/// bottom left. In squares, they go up and down in turn.
const fn diagonals<const N: usize>(width: usize, height: usize) -> [u16; N] {
    assert!(N == width * height, "an order for each value");
    let mut order = [0; N];
    let mut at = 0;
    let mut diagonal = 0;
    while diagonal < width + height - 1 {
        let goes_down = height > width || (height == width && diagonal % 2 == 1);
        let mut step = 0;
        while step <= diagonal {
            let row = if goes_down { step } else { diagonal - step };
            let column = diagonal - row;
            if row < height && column < width {
                order[at] = place(row, column, width);
                at += 1;
            }
            step += 1;
        }
        diagonal += 1;
    }
    order
}

static D4X4: [u16; 16] = diagonals(4, 4);
static D4X8: [u16; 32] = diagonals(4, 8);
static D8X4: [u16; 32] = diagonals(8, 4);
static D8X8: [u16; 64] = diagonals(8, 8);
static D4X16: [u16; 64] = diagonals(4, 16);
static D16X4: [u16; 64] = diagonals(16, 4);
static D8X16: [u16; 128] = diagonals(8, 16);
static D16X8: [u16; 128] = diagonals(16, 8);
static D16X16: [u16; 256] = diagonals(16, 16);
static D8X32: [u16; 256] = diagonals(8, 32);
static D32X8: [u16; 256] = diagonals(32, 8);
static D16X32: [u16; 512] = diagonals(16, 32);
static D32X16: [u16; 512] = diagonals(32, 16);
static D32X32: [u16; 1024] = diagonals(32, 32);

impl TransformSize {
    /// In which order the values are in the stream (`get_scan`): their places, row by row. Transforms that have a side
    /// of 64 samples have the order of the [coded](Self::coded) size.
    pub(super) fn order(self, direction: Direction) -> &'static [u16] {
        let (across, down) = self.logs();
        let count = 1 << (across + down + 4);
        match direction {
            Direction::Down => &ROWS[..count],
            Direction::Across => &COLUMNS[usize::from(across)][usize::from(down)][..count],
            Direction::Both => match self.coded() {
                Self::T4x4 => &D4X4,
                Self::T4x8 => &D4X8,
                Self::T8x4 => &D8X4,
                Self::T8x8 => &D8X8,
                Self::T4x16 => &D4X16,
                Self::T16x4 => &D16X4,
                Self::T8x16 => &D8X16,
                Self::T16x8 => &D16X8,
                Self::T16x16 => &D16X16,
                Self::T8x32 => &D8X32,
                Self::T32x8 => &D32X8,
                Self::T16x32 => &D16X32,
                Self::T32x16 => &D32X16,
                _ => &D32X32,
            },
        }
    }
}
