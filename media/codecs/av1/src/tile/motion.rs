//! Motion within a tile (sections 5.11.31 to 5.11.33, 6.10.25 and 7.10.2).

use core::ops::{Range, Shl, Shr};

use crate::tile::block::Block;
use crate::tile::cdfs::Vectors;
use crate::tile::symbols::Symbols;
use crate::tile::{Pixel, Tile};
use crate::{Error, Filter};

/// The precision allowed for differences and candidates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Precision {
    /// Whole luma samples, including intra block copies.
    Whole,

    /// Quarter-sample steps.
    Quarter,

    /// Eighth-sample steps with high precision enabled.
    Eighth,
}

/// The second reference is absent (`NONE`). Zero means a second prediction from this frame instead.
pub(super) const NONE: u8 = 8;

/// How a vector was selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Method {
    /// The first neighbor in the list.
    Nearest,

    /// A later neighbor in the list.
    Near,

    /// The motion of the whole picture.
    Global,

    /// A difference from the predicted displacement.
    New,
}

/// One choice of methods for a block (`YMode`). A pair can use the same method for both vectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Selection {
    /// The first candidate for every reference.
    Nearest,

    /// A later candidate for every reference.
    Near,

    /// Each reference's global motion.
    Global,

    /// Explicit differences for every reference.
    New,

    /// First candidate for the first reference, difference for the second.
    NearestNew,

    /// Difference for the first reference, first candidate for the second.
    NewNearest,

    /// Later candidate for the first reference, difference for the second.
    NearNew,

    /// Difference for the first reference, later candidate for the second.
    NewNear,
}

impl Selection {
    /// In the order of the compound mode symbol.
    pub(super) const PAIRS: [Self; 8] = [
        Self::Nearest,
        Self::Near,
        Self::NearestNew,
        Self::NewNearest,
        Self::NearNew,
        Self::NewNear,
        Self::Global,
        Self::New,
    ];

    /// How each list obtains its motion vector (`get_mode`).
    pub(super) const fn methods(self) -> [Method; 2] {
        match self {
            Self::Nearest => [Method::Nearest; 2],
            Self::Near => [Method::Near; 2],
            Self::Global => [Method::Global; 2],
            Self::New => [Method::New; 2],
            Self::NearestNew => [Method::Nearest, Method::New],
            Self::NewNearest => [Method::New, Method::Nearest],
            Self::NearNew => [Method::Near, Method::New],
            Self::NewNear => [Method::New, Method::Near],
        }
    }
}

/// How a pair was combined. Neighbors use both the group and the weighting choice as contexts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Blend {
    /// Equal weights, or a single prediction.
    Average,

    /// Weights from the distances in display order.
    Distance,

    /// Weights from a wedge or sample differences.
    Mask,
}

/// What later blocks and the loop filter need to know of a prediction by motion.
#[derive(Clone, Copy, Debug)]
pub(super) struct Motion {
    /// Numbers 1 through 7 name the references, zero is this frame and [`NONE`] means absent.
    pub(super) references: [u8; 2],

    /// Displacement in each of them.
    pub(super) vectors: [Vector; 2],

    /// Methods used for the displacements, also needed by neighboring blocks.
    pub(super) selection: Selection,

    /// Vertical and horizontal interpolation.
    pub(super) filters: [Filter; 2],

    /// How this block combines two predictions.
    pub(super) blend: Blend,
}

impl Motion {
    /// The references of an intra block. A copy adds a displacement to this.
    pub(super) const INTRA: Self = Self {
        references: [0, NONE],
        vectors: [Vector::ZERO; 2],
        selection: Selection::Nearest,
        filters: [Filter::Normal; 2],
        blend: Blend::Average,
    };

    /// Whether two other frames contribute.
    pub(super) fn is_pair(&self) -> bool {
        (1..=7).contains(&self.references[1])
    }
}

/// Motion in eighths of a luma sample, relative to the current block (`Mv`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Vector {
    /// Positive toward the bottom.
    pub(super) row: i16,

    /// Positive to the right.
    pub(super) column: i16,
}

impl Vector {
    /// No motion.
    pub(super) const ZERO: Self = Self { row: 0, column: 0 };

    /// Adds the coded difference, rejecting components outside the permitted range before narrowing.
    pub(super) fn read(
        self,
        symbols: &mut Symbols<'_>,
        cdfs: &mut Vectors,
        precision: Precision,
    ) -> Result<Self, Error> {
        let joint = symbols.next(&mut cdfs.joint);
        let mut component = |index: usize, predicted: i16, changes: bool| {
            if !changes {
                return Ok(predicted);
            }
            let difference = cdfs.difference(symbols, index, precision);
            let value = i32::from(predicted) + difference;
            if value.abs() >= 16_384 {
                return Err(Error::Value("mv"));
            }
            i16::try_from(value).map_err(|_| Error::Value("mv"))
        };
        Ok(Self {
            row: component(0, self.row, joint >= 2)?,
            column: component(1, self.column, joint == 1 || joint == 3)?,
        })
    }

    /// Bounds a candidate to the frame plus a margin of one block and 16 samples (`clamp_mv_row`, `clamp_mv_col`).
    pub(super) fn clamped(self, block: &Block, rows: u32, columns: u32) -> Self {
        let (width, height) = block.size.units();
        let limit = |value: i16, at: u32, length: u32, total: u32| {
            let low = -32 * (at + length).cast_signed() - 128;
            let high = 32 * (total - at).cast_signed() + 128;
            i16::try_from(i32::from(value).clamp(low, high)).unwrap_or(value)
        };
        Self {
            row: limit(self.row, block.row, height, rows),
            column: limit(self.column, block.column, width, columns),
        }
    }

    /// Whole samples round to nearest with ties toward zero. Quarters truncate (`lower_mv_precision`).
    pub(super) fn lowered(self, precision: Precision) -> Self {
        let lower = |value: i16| match precision {
            Precision::Whole => {
                let a = i32::from(value);
                i16::try_from(a.signum() * ((a.abs() + 3) / 8) * 8).unwrap_or(value)
            }
            Precision::Quarter => value / 2 * 2,
            Precision::Eighth => value,
        };
        Self {
            row: lower(self.row),
            column: lower(self.column),
        }
    }
}

impl Vectors {
    /// One component, including the fractional bits allowed by this frame (`read_mv_component`).
    fn difference(&mut self, symbols: &mut Symbols<'_>, index: usize, precision: Precision) -> i32 {
        let negative = symbols.is(&mut self.sign[index]);
        let class = symbols.next(&mut self.class[index]);
        let whole = if class == 0 {
            i32::from(symbols.is(&mut self.small[index]))
        } else {
            let mut value = 1_i32.shl(class);
            for (bit, cdf) in self.bits[index][..class].iter_mut().enumerate() {
                value += i32::from(symbols.is(cdf)).shl(bit);
            }
            value
        };
        let fraction = match (precision, class) {
            (Precision::Whole, _) => 3,
            (_, 0) => symbols.next(&mut self.small_fraction[index][whole.cast_unsigned() as usize]),
            _ => symbols.next(&mut self.fraction[index]),
        };
        let last = if precision != Precision::Eighth {
            true
        } else if class == 0 {
            symbols.is(&mut self.small_precise[index])
        } else {
            symbols.is(&mut self.precise[index])
        };
        let magnitude = 8 * whole + 2 * i32::from(fraction.to_le_bytes()[0]) + i32::from(last) + 1;
        if negative { -magnitude } else { magnitude }
    }
}

impl<S: Pixel> Tile<'_, S> {
    /// A copy uses the first displacement from nearby copies (`assign_mv`).
    fn predicted_copy(&self, block: &Block) -> Vector {
        if let Some(vector) = self.nearby_copy(block) {
            return vector;
        }

        // The first superblock row has nothing above it to copy.
        let side = if self.frame.sequence.has_large_blocks {
            128_i16
        } else {
            64
        };
        if block.row - self.rows.start < u32::from(side.cast_unsigned()) / 4 {
            Vector {
                row: 0,
                column: -8 * (side + 256),
            }
        } else {
            Vector {
                row: -8 * side,
                column: 0,
            }
        }
    }

    /// Reads and checks the displacement before any of its samples are used (`is_mv_valid`).
    pub(super) fn read_copy(&mut self, block: &Block) -> Result<Vector, Error> {
        let vector = self.predicted_copy(block).read(
            &mut self.symbols,
            &mut self.cdfs.copies,
            Precision::Whole,
        )?;
        self.symbols.check()?;
        let sequence = &self.frame.sequence;
        let (mut x, mut y) = sequence.layout.step(1);
        if !self.has_color(block) {
            (x, y) = (1, 1);
        }
        let (width, height) = block.size.units();
        let right = source_end(&self.columns, block.column, width, x, vector.column)?;
        let bottom = source_end(&self.rows, block.row, height, y, vector.row)?;
        let large = u32::from(sequence.has_large_blocks);
        let side = 64 * (1 + large);
        let active = (4 * block.row / side, block.column / 16);
        let source = ((bottom - 1) / side, (right - 1) / 64);
        let columns = (self.columns.end - self.columns.start).div_ceil(16);
        if !available(active, source, columns, large) {
            return Err(Error::Value("mv"));
        }
        Ok(vector)
    }

    /// Uses the luma displacement for each plane. An odd component can fall halfway between color samples.
    pub(super) fn copy_block(&mut self, block: &Block) -> Result<(), Error> {
        let layout = self.frame.sequence.layout;
        let vector = block.motion().vectors[0];
        for plane in 0..if self.has_color(block) { 3 } else { 1 } {
            let size = block
                .size
                .in_plane(layout, plane)
                .ok_or(Error::Value("partition"))?;
            let (width, height) = size.units();
            let (across, down) = layout.step(plane);
            let axis = |at: u32, step: u32, movement: i16| {
                let start = at / step * 4;
                let from = (start * step)
                    .checked_add_signed(i32::from(movement) / 8)
                    .ok_or(Error::Value("mv"))?;
                Ok::<_, Error>((
                    start as usize,
                    (from / step) as usize,
                    (from % step) as usize,
                ))
            };
            let (x, left, extra_x) = axis(block.column, across, vector.column)?;
            let (y, top, extra_y) = axis(block.row, down, vector.row)?;
            let dest = self.state.picture.stored_mut(plane);
            let stride = dest.stride();
            let samples = dest.into_samples();
            let width = (4 * width as usize).min(stride - x);
            let height = (4 * height as usize).min(samples.len() / stride - y);
            for row in 0..height {
                let from = (top + row) * stride + left;
                let to = (y + row) * stride + x;
                if extra_x == 0 && extra_y == 0 {
                    samples.copy_within(from..from + width, to);
                } else {
                    for i in 0..width {
                        let pair = |at: usize| samples[at].value() + samples[at + extra_x].value();
                        let sum = pair(from + i) + pair(from + i + extra_y * stride);
                        samples[to + i] = S::of((sum + 2).shr(2_u32));
                    }
                }
            }
        }
        Ok(())
    }
}

/// End of the source in luma samples. A small block with shared color reaches into the preceding unit.
fn source_end(
    tile: &Range<u32>,
    at: u32,
    length: u32,
    step: u32,
    movement: i16,
) -> Result<u32, Error> {
    let start = 4 * at.cast_signed() + i32::from(movement) / 8;
    let end = start + 4 * length.cast_signed();
    let extra = if length < step { 4 } else { 0 };
    if start - extra < 4 * tile.start.cast_signed() || end > 4 * tile.end.cast_signed() {
        return Err(Error::Value("mv"));
    }
    Ok(end.cast_unsigned())
}

/// Both scan order and distance from the active decoding front constrain copies. Columns count 64 samples in either
/// superblock size (`INTRABC_DELAY_SB64`).
fn available(active: (u32, u32), source: (u32, u32), columns: u32, large: u32) -> bool {
    let Some(earlier) = active.0.checked_sub(source.0) else {
        return false;
    };
    source.1 + 4 < active.1 + earlier * columns && source.1 + 4 < active.1 + earlier * (5 + large)
}

#[cfg(test)]
mod tests {
    use super::{available, source_end};
    use crate::Error;

    #[test]
    fn the_whole_source_must_fit_in_the_tile() {
        let outside = Err(Error::Value("mv"));
        assert_eq!(source_end(&(16..32), 25, 1, 1, -8 * 36), Ok(68));

        // The preceding four samples share the same color. They need to fit as well.
        assert_eq!(source_end(&(16..32), 25, 1, 2, -8 * 36), outside);
        assert_eq!(source_end(&(16..32), 25, 1, 2, -8 * 32), Ok(72));
        assert_eq!(source_end(&(16..32), 24, 2, 2, 8 * 24), Ok(128));
        assert_eq!(source_end(&(16..32), 24, 2, 2, 8 * 25), outside);
    }

    #[test]
    fn a_copy_must_be_behind_both_decoding_limits() {
        assert!(!available((0, 4), (0, 0), 8, 0));
        assert!(available((0, 5), (0, 0), 8, 0));
        assert!(!available((0, 7), (1, 0), 8, 0));

        // Within the previous row of a wide tile the diagonal limit depends on the superblock size.
        assert!(!available((1, 0), (0, 1), 12, 0));
        assert!(available((1, 0), (0, 1), 12, 1));

        // In a narrow tile the distance in scan order can still be too short.
        assert!(!available((2, 0), (0, 0), 2, 1));
        assert!(available((3, 0), (0, 0), 2, 1));
    }
}
