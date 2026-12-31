//! What is known of the blocks of a frame.

use alloc::vec::Vec;
use core::mem::size_of;
use core::ops::Range;

use crate::Error;
use crate::frame::Size;
use crate::tile::motion::Motion;
use crate::tile::size::{BlockSize, TransformSize};

/// How samples are predicted from those around them (`intra_frame_y_mode` and `uv_mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    /// The mean of those above and to the left.
    Dc,

    /// Those above.
    Vertical,

    /// Those to the left.
    Horizontal,

    /// From above and to the right, at 45 degrees. The number of each direction is its angle, against the clock from the
    /// one to the right.
    D45,

    /// From above and to the left.
    D135,

    /// The same, but steeper.
    D113,

    /// The same, but flatter.
    D157,

    /// From below and to the left.
    D203,

    /// From above and to the right, but steeper than 45 degrees.
    D67,

    /// A smooth area between all edges.
    Smooth,

    /// The same between top and bottom.
    SmoothVertical,

    /// The same between left and right.
    SmoothHorizontal,

    /// The one of the three neighbors that is closest to a plane through them.
    Paeth,

    /// From the samples of brightness, which is for color only (`UV_CFL_PRED`).
    Luma,
}

impl Mode {
    /// All of them in the order of the standard.
    pub(super) const ALL: [Self; 14] = [
        Self::Dc,
        Self::Vertical,
        Self::Horizontal,
        Self::D45,
        Self::D135,
        Self::D113,
        Self::D157,
        Self::D203,
        Self::D67,
        Self::Smooth,
        Self::SmoothVertical,
        Self::SmoothHorizontal,
        Self::Paeth,
        Self::Luma,
    ];

    /// Which of the 8 directions it is, if it is one.
    pub(super) const fn direction(self) -> Option<usize> {
        match self {
            Self::Dc
            | Self::Smooth
            | Self::SmoothVertical
            | Self::SmoothHorizontal
            | Self::Paeth
            | Self::Luma => None,
            _ => Some(self as usize - 1),
        }
    }

    /// The kind that the modes of the next blocks depend on (`Intra_Mode_Context`).
    pub(super) const fn context(self) -> usize {
        match self {
            Self::Dc | Self::Smooth | Self::Paeth | Self::Luma => 0,
            Self::Vertical | Self::SmoothVertical => 1,
            Self::Horizontal | Self::SmoothHorizontal => 2,
            Self::D45 | Self::D67 => 3,
            Self::D135 | Self::D113 | Self::D157 | Self::D203 => 4,
        }
    }
}

/// How the brightness of a block is predicted by a filter over the samples around it (`filter_intra_mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Filter {
    Dc,
    Vertical,
    Horizontal,
    D157,
    Paeth,
}

impl Filter {
    /// All of them in the order of the standard.
    pub(super) const ALL: [Self; 5] = [
        Self::Dc,
        Self::Vertical,
        Self::Horizontal,
        Self::D157,
        Self::Paeth,
    ];

    /// The mode whose kinds of transforms are as likely (`Filter_Intra_Mode_To_Intra_Dir`).
    pub(super) const fn mode(self) -> Mode {
        match self {
            Self::Dc | Self::Paeth => Mode::Dc,
            Self::Vertical => Mode::Vertical,
            Self::Horizontal => Mode::Horizontal,
            Self::D157 => Mode::D157,
        }
    }
}

/// How the color of a block is predicted.
#[derive(Clone, Copy, Debug)]
pub(super) struct Chroma {
    pub(super) mode: Mode,

    /// By how many steps of 3 degrees its direction is turned: -3 to 3.
    pub(super) angle: i8,

    /// How much of the contrast of brightness each plane takes over, in eighths (`CflAlphaU` and `CflAlphaV`). This is
    /// for [`Mode::Luma`].
    pub(super) shares: [i8; 2],
}

/// The colors that the samples of a block are chosen from.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Palette {
    /// Where they are among [`Blocks::colors`].
    pub(super) start: u32,

    /// How many there are: 2 to 8, or 0 if there is no palette.
    pub(super) count: u8,
}

/// A block's palettes are consecutive in the list of colors. Both color planes have the same number of entries.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Palettes {
    /// Where the first nonempty palette starts.
    first: u32,

    /// Number of entries for brightness and for each color plane.
    counts: [u8; 2],
}

impl Palettes {
    /// Notes a palette, in the order of the planes.
    pub(super) fn set(&mut self, plane: usize, palette: Palette) {
        if self.counts[0] == 0 {
            self.first = palette.start;
        }
        self.counts[plane] = palette.count;
    }

    /// The colors for a plane.
    pub(super) fn get(self, plane: usize) -> Palette {
        let count = self.counts[plane.min(1)];
        let before = match plane {
            0 => 0,
            1 => self.counts[0],
            _ => self.counts[0] + self.counts[1],
        };
        Palette {
            start: self.first + u32::from(before),
            count,
        }
    }
}

/// The two kinds of prediction use the same space in the frame's block table.
#[derive(Clone, Copy, Debug)]
pub(super) enum Prediction {
    /// From samples around the block.
    Intra(Intra),

    /// From another frame or a copy in this one.
    Motion(Motion),
}

/// What is known of a block.
#[derive(Clone, Copy, Debug)]
pub(super) struct Block {
    pub(super) size: BlockSize,

    /// The first row of samples of brightness, in units of 4 (`MiRow`).
    pub(super) row: u32,

    /// The first column, in the same units (`MiCol`).
    pub(super) column: u32,

    /// Whether it is no more than its prediction (`skip`).
    pub(super) is_empty: bool,

    /// To which segment it belongs (`segment_id`).
    pub(super) segment: u8,

    /// Whether it takes its segment from the previous map (`seg_id_predicted`).
    pub(super) predicted_segment: bool,

    /// Whether both references and their motion are implicit (`skip_mode`).
    pub(super) skip_mode: bool,

    /// Samples to which the transformed residual will be added.
    pub(super) prediction: Prediction,

    /// The size of its transforms of brightness (`TxSize`).
    pub(super) transform: TransformSize,

    /// By how much the strengths of the loop filter are changed (`DeltaLF`).
    pub(super) filter_changes: [i8; 4],
}

/// Prediction from samples in the same picture, without a displacement.
#[derive(Clone, Copy, Debug)]
pub(super) struct Intra {
    /// How brightness is predicted (`YMode`).
    pub(super) mode: Mode,

    /// By how many steps of 3 degrees its direction is turned (`AngleDeltaY`).
    pub(super) angle: i8,

    /// The filter that predicts brightness, if there is one. The mode is [`Mode::Dc`] then.
    pub(super) filter: Option<Filter>,

    /// How color is predicted. Of small blocks that share their color, only the last one has this.
    pub(super) chroma: Option<Chroma>,

    /// Where each plane's colors are.
    pub(super) palettes: Palettes,
}

impl Default for Intra {
    fn default() -> Self {
        Self {
            mode: Mode::Dc,
            angle: 0,
            filter: None,
            chroma: None,
            palettes: Palettes::default(),
        }
    }
}

impl Block {
    /// Whether prediction uses motion, including copies from the same picture (`is_inter`).
    pub(super) fn is_inter(&self) -> bool {
        matches!(self.prediction, Prediction::Motion(_))
    }

    /// A neighbor predicted by motion has no colors to reuse and no direction.
    pub(super) fn intra(&self) -> Intra {
        match self.prediction {
            Prediction::Intra(intra) => intra,
            Prediction::Motion(_) => Intra::default(),
        }
    }

    /// The motion used for prediction. An intra neighbor has no external references.
    pub(super) fn motion(&self) -> Motion {
        match self.prediction {
            Prediction::Motion(motion) => motion,
            Prediction::Intra(_) => Motion::INTRA,
        }
    }
}

/// All blocks of a frame.
#[derive(Debug)]
pub(super) struct Blocks {
    /// The size of the frame in units of 4 samples (`MiRows`).
    pub(super) rows: u32,

    /// The same across (`MiCols`).
    pub(super) columns: u32,

    /// The blocks in the order of the stream.
    all: Vec<Block>,

    /// Block number at each 4x4 unit, in row order. The two highest numbers mark lost or unwritten areas.
    at: Vec<u32>,

    /// Luma transform sizes within blocks that may split them independently (`InterTxSizes`).
    splits: Vec<TransformSize>,

    /// The colors of all palettes.
    colors: Vec<u16>,
}

/// How many colors there can be for each unit of 4x4 samples: 24 for each block of 8x8 samples or more.
const COLORS: usize = 6;

/// Marker at the top left of a square that was lost. The whole frame has at most 2^28 units.
const LOST: u32 = u32::MAX;

/// The part of a partition that has not yet been read.
const UNWRITTEN: u32 = LOST - 1;

impl Blocks {
    /// Those of a frame of which nothing has been read yet.
    pub(super) fn new(size: &Size, splits: Vec<TransformSize>) -> Result<Self, Error> {
        let (rows, columns) = (size.rows(), size.columns());
        let units = rows as usize * columns as usize;
        let mut at = Vec::new();
        at.try_reserve_exact(units).map_err(|_| Error::Memory)?;
        at.resize(units, UNWRITTEN);
        Ok(Self {
            rows,
            columns,
            all: Vec::new(),
            at,
            splits,
            colors: Vec::new(),
        })
    }

    /// How many bytes they can take at most for a frame of a size.
    pub(super) fn most(size: &Size) -> u64 {
        let units = u64::from(size.rows()) * u64::from(size.columns());
        let each = size_of::<Block>() + size_of::<u32>() + COLORS * size_of::<u16>();
        units * each as u64
    }

    /// How many units of 4x4 samples there are.
    const fn units(&self) -> usize {
        self.rows as usize * self.columns as usize
    }

    /// How many there are so far.
    #[cfg(test)]
    pub(super) const fn len(&self) -> usize {
        self.all.len()
    }

    /// The block at a place that has been read already.
    pub(super) fn get(&self, row: u32, column: u32) -> &Block {
        let place = row as usize * self.columns as usize + column as usize;
        &self.all[self.at[place] as usize]
    }

    /// Only this camera tile can be read until the next reset. A new entry can revisit
    /// the same tile with different partitions, even if the previous entry failed.
    pub(super) fn reset_tile(&mut self, rows: Range<u32>, columns: Range<u32>) {
        self.all.clear();
        self.colors.clear();
        for row in rows {
            let offset = row * self.columns;
            let part = (offset + columns.start) as usize..(offset + columns.end) as usize;
            self.at[part.clone()].fill(UNWRITTEN);
            if !self.splits.is_empty() {
                self.splits[part].fill(TransformSize::T4x4);
            }
        }
    }

    /// Marks the top left of each lost 64x64 square, including one in which decoding stopped partway through.
    pub(super) fn lose(&mut self, rows: Range<u32>, columns: Range<u32>) {
        for row in rows.step_by(16) {
            for column in columns.clone().step_by(16) {
                self.at[(row * self.columns + column) as usize] = LOST;
            }
        }
    }

    /// Whether the 64x64 square in this row and column is lost.
    pub(super) fn lost(&self, row: usize, column: usize) -> bool {
        self.at[16 * (row * self.columns as usize + column)] == LOST
    }

    /// The block at a place inside the tile, if that part of the partition has been decoded.
    pub(super) fn written(&self, row: u32, column: u32) -> Option<&Block> {
        let place = row as usize * self.columns as usize + column as usize;
        self.all.get(self.at[place] as usize)
    }

    /// Records a leaf of the transform tree. The last transform can extend beyond the frame.
    pub(super) fn set_transform(&mut self, row: u32, column: u32, size: TransformSize) {
        let (width, height) = size.units();
        let end = (column + width).min(self.columns) as usize;
        let rows = self.splits.chunks_exact_mut(self.columns as usize);
        for row in rows.skip(row as usize).take(height as usize) {
            row[column as usize..end].fill(size);
        }
    }

    /// Size of the transform at this location in a block with selectable transform sizes.
    pub(super) fn split_at(&self, row: u32, column: u32) -> TransformSize {
        self.splits[(row * self.columns + column) as usize]
    }

    /// Adds a block, which may go beyond the end of the frame.
    pub(super) fn add(&mut self, block: Block) -> Result<(), Error> {
        let number = u32::try_from(self.all.len()).map_err(|_| Error::Value("partition"))?;

        // Each starts in a unit of its own.
        let units = self.units();
        grow(&mut self.all, units, 1)?;
        let (width, height) = block.size.units();
        let end = (block.column + width).min(self.columns) as usize;
        let rows = self.at.chunks_exact_mut(self.columns as usize);
        for row in rows.skip(block.row as usize).take(height as usize) {
            row[block.column as usize..end].fill(number);
        }
        self.all.push(block);
        Ok(())
    }

    /// Keeps a palette for the blocks that come after it.
    pub(super) fn add_palette(&mut self, colors: &[u16]) -> Result<Palette, Error> {
        let count = u8::try_from(colors.len()).map_err(|_| Error::Value("palette_size"))?;
        let most = self.units() * COLORS;
        grow(&mut self.colors, most, colors.len())?;
        let start = u32::try_from(self.colors.len()).map_err(|_| Error::Memory)?;
        self.colors.extend_from_slice(colors);
        Ok(Palette { start, count })
    }

    /// The colors of a palette.
    pub(super) fn palette(&self, palette: Palette) -> &[u16] {
        let start = palette.start as usize;
        &self.colors[start..start + usize::from(palette.count)]
    }
}

/// Makes room for `more` items in a list that never has more than `most`. The room grows in steps, so that it isn't much
/// larger than what is used, and never beyond `most`.
fn grow<T>(list: &mut Vec<T>, most: usize, more: usize) -> Result<(), Error> {
    let left = most.saturating_sub(list.len());
    if more > left {
        return Err(Error::Value("partition"));
    }
    if list.capacity() - list.len() >= more {
        return Ok(());
    }
    let step = list.capacity().max(64).min(left).max(more);
    list.try_reserve_exact(step).map_err(|_| Error::Memory)
}

#[test]
fn blocks_do_not_round_the_last_allocation_up_to_a_power_of_two() {
    // A 192x64 frame can have 768 blocks of 4x4.
    let mut blocks = Vec::new();
    for _ in 0..768 {
        grow(&mut blocks, 768, 1).unwrap();
        blocks.push(0_u32);
    }
    assert_eq!(blocks.capacity(), 768);
    assert_eq!(grow(&mut blocks, 768, 1), Err(Error::Value("partition")));
}

#[test]
fn motion_fits_in_the_space_saved_by_sharing_palette_offsets() {
    assert_eq!(size_of::<Block>(), 36);
    assert_eq!(size_of::<TransformSize>(), 1);
}
