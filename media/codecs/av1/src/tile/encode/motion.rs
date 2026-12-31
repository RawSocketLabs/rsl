//! Single-reference motion for 8×8 blocks. Look for integer luma offsets
//! and use the decoder's interpolation for subsampled chroma.

mod search;

use alloc::collections::TryReserveError;
use alloc::vec::Vec;
use core::ops::Range;

use media_picture::{Frame, Plane};

use super::{SIDE, Writer};
use crate::tile::around::Place;
use crate::tile::cdfs::{Cdfs, Vectors};
use crate::tile::interpolate::{Region, Rounding};
use crate::tile::motion::Vector;
use crate::tile::stack::Stack;

/// Look back up to three rows of 8×8 blocks (section 7.10.2).
const ABOVE: usize = 3;

/// Spatial motion history for one tile, with the immediately preceding
/// reconstruction as the only reference picture.
pub(super) struct History<'a> {
    /// LAST reference, also visible across tile boundaries.
    frame: &'a Frame<u8>,

    /// One displacement shared as a search candidate across this tile.
    pan: Vector,

    /// Block columns covered by this tile.
    columns: Range<usize>,

    /// Recent vectors and whether their differences were sent explicitly.
    /// Unvisited blocks, including an unavailable above-right, have no entry.
    blocks: Vec<Option<(Vector, bool)>>,
}

/// One selected displacement and the context for writing it.
pub(super) struct Prediction<'a> {
    /// LAST reference.
    frame: &'a Frame<u8>,

    /// Position of the current block, in units of 8×8 luma samples.
    at: (usize, usize),

    /// Displacement in eighths of a luma sample.
    vector: Vector,

    /// Neighbors ranked in the same order as in the decoder.
    stack: Stack,
}

impl<'a> History<'a> {
    pub(super) fn new(
        frame: &'a Frame<u8>,
        source: Plane<'_, u8>,
        columns: Range<usize>,
        quantizer: u8,
    ) -> Result<Self, TryReserveError> {
        let count = (SIDE + ABOVE) * columns.len();
        let mut blocks = Vec::new();
        blocks.try_reserve_exact(count)?;
        blocks.resize(count, None);
        Ok(Self {
            frame,
            pan: search::pan(
                source,
                frame.plane(0),
                columns.start + columns.len() / 2,
                quantizer,
            ),
            columns,
            blocks,
        })
    }

    /// Keep just the last three block rows and make room for the next superblocks.
    pub(super) fn advance(&mut self) {
        let width = self.columns.len();
        self.blocks.copy_within(SIDE * width.., 0);
        self.blocks[ABOVE * width..].fill(None);
    }

    /// Spatial candidates in scan order. Since each block occupies two
    /// units along each axis, each scan line visits just one neighbor.
    pub(super) fn select(
        &mut self,
        x: usize,
        y: usize,
        source: Plane<'_, u8>,
        quantizer: u8,
    ) -> Prediction<'a> {
        let column = x - self.columns.start;
        let row = ABOVE + y % SIDE;
        let width = self.columns.len();
        let get = |dx: isize, up: usize| {
            let c = column.checked_add_signed(dx)?;
            (c < width)
                .then(|| self.blocks[(row - up) * width + c])
                .flatten()
        };
        let close = [get(0, 1), get(-1, 0), get(1, 1)];
        let other = [get(-1, 1), get(0, 2), get(-2, 0), get(0, 3), get(-3, 0)];
        let stack = Stack::for_last(close, other.map(|cell| cell.map(|(v, _)| v)));
        let vector = search::find(
            source,
            self.frame.plane(0),
            (x, y),
            stack.first(),
            self.pan,
            quantizer,
        );
        let explicit = vector != Vector::ZERO && vector != stack.first();
        self.blocks[row * width + column] = Some((vector, explicit));
        Prediction {
            frame: self.frame,
            at: (x, y),
            vector,
            stack,
        }
    }
}

impl Prediction<'_> {
    /// A luma block, or the top-left 4×4 of the same array for a chroma block.
    pub(super) fn samples(&self, plane: usize) -> [[u8; 8]; 8] {
        let width = if plane == 0 { 8 } else { 4 };
        let at = Place {
            row: self.at.1 * width,
            column: self.at.0 * width,
            width,
            height: width,
        };
        let mut filtered = [0; 64];
        let region = Region {
            plane,
            at,
            rounding: Rounding::new(8, false),
        };
        region.unscaled(self.frame.plane(plane), self.vector, &mut filtered);
        let mut result = [[0; 8]; 8];
        for (row, from) in result
            .iter_mut()
            .zip(filtered.chunks_exact(width))
            .take(width)
        {
            for (to, &value) in row.iter_mut().zip(from) {
                *to = value.clamp(0, 255).to_le_bytes()[0];
            }
        }
        result
    }

    /// Select LAST, then signal either global (zero), nearest, or a
    /// difference from the highest-ranked spatial predictor.
    pub(super) fn write(
        &self,
        writer: &mut Writer<'_>,
        cdfs: &mut Cdfs,
    ) -> Result<(), TryReserveError> {
        let modes = &mut cdfs.inter;
        writer.put(&mut modes.is_inter[0], 1)?;
        let context = if self.stack.new == 0 { 1 } else { 2 };
        for step in [0, 2, 3] {
            writer.put(&mut modes.single[context][step], 0)?;
        }
        let first = self.stack.first();
        let nearest = self.vector == first && self.vector != Vector::ZERO;
        let implicit = nearest || self.vector == Vector::ZERO;
        writer.put(&mut modes.not_new[self.stack.new], usize::from(implicit))?;
        if implicit {
            writer.put(&mut modes.not_global[0], usize::from(nearest))?;
            if nearest {
                writer.put(&mut modes.not_nearest[self.stack.near], 0)?;
            }
            return Ok(());
        }
        if let Some(context) = self.stack.second_context() {
            writer.put(&mut modes.later[context], 0)?;
        }
        let differences = [
            self.vector.row - first.row,
            self.vector.column - first.column,
        ];
        let joint = 2 * usize::from(differences[0] != 0) + usize::from(differences[1] != 0);
        writer.put(&mut cdfs.motion.joint, joint)?;
        for (index, difference) in differences.into_iter().enumerate() {
            if difference != 0 {
                writer.component(&mut cdfs.motion, index, difference)?;
            }
        }
        Ok(())
    }
}

impl Writer<'_> {
    /// Whole-pixel differences have fractional symbol 3 because their
    /// magnitude is coded after subtracting one eighth (section 5.11.32).
    fn component(
        &mut self,
        cdfs: &mut Vectors,
        index: usize,
        value: i16,
    ) -> Result<(), TryReserveError> {
        self.put(&mut cdfs.sign[index], usize::from(value < 0))?;
        let whole = usize::from(value.unsigned_abs() / 8) - 1;
        let class = whole.max(1).ilog2() as usize;
        self.put(&mut cdfs.class[index], class)?;
        if class == 0 {
            self.put(&mut cdfs.small[index], whole)?;
            self.put(&mut cdfs.small_fraction[index][whole], 3)?;
        } else {
            for (bit, cdf) in cdfs.bits[index][..class].iter_mut().enumerate() {
                self.put(cdf, (whole >> bit) & 1)?;
            }
            self.put(&mut cdfs.fraction[index], 3)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn vector_classes_cover_the_difference_between_both_ends_of_the_search() {
    use crate::tile::motion::Precision;
    use crate::tile::symbols::Symbols;

    let mut bytes = Vec::new();
    let mut cdfs = Cdfs::new(60).motion;
    let mut writer = Writer::new(&mut bytes);
    let differences = (-32..=32).filter(|&n| n != 0).map(|n| n * 8);
    for d in differences.clone() {
        writer.put(&mut cdfs.joint, 3).expect("both axes");
        writer.component(&mut cdfs, 0, d).expect("row");
        writer.component(&mut cdfs, 1, -d).expect("column");
    }
    writer.finish().expect("end");
    let mut symbols = Symbols::new(&bytes, true);
    let mut cdfs = Cdfs::new(60).motion;
    for d in differences {
        let actual = Vector::ZERO
            .read(&mut symbols, &mut cdfs, Precision::Quarter)
            .expect("motion");
        assert_eq!(actual, Vector { row: d, column: -d });
    }
    symbols.finish().expect("trailing bit");
}

#[cfg(test)]
#[test]
fn a_diagonal_half_sample_rounds_after_each_chroma_pass() {
    use media_picture::{Edges, Format, Layout};

    let format = Format::new(8, 8, Layout::Yuv420, 8);
    let mut frame = Frame::<u8>::new(format, Edges::default(), 96).expect("frame");
    frame.stored_mut(1).into_samples()[5] = 251;
    let prediction = Prediction {
        frame: &frame,
        at: (0, 0),
        vector: Vector {
            row: -8,
            column: -8,
        },
        stack: Stack::for_last([None; 3], [None; 5]),
    };

    // The two middle taps each weigh 76. Rounding 251 * 76 / 8 to
    // 2385, then 2385 * 76 / 2048 gives 89. One rounding gives 88.
    let chroma = prediction.samples(1);
    assert_eq!(&chroma[1][1..3], &[89, 89]);
    assert_eq!(&chroma[2][1..3], &[89, 89]);
}
