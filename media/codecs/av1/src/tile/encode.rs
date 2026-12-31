//! Encode one tile from a progressive 8-bit 4:2:0 picture.

mod coefficients;
mod cosine;
mod range;

use alloc::collections::TryReserveError;
use alloc::vec::Vec;
use core::{array, ops::Range};

use media_picture::{Frame, Plane};

use super::cdfs::Cdfs;
use super::coefficients::Trace;
use super::partition::Partition;
use super::size::TransformSize;
use range::Writer;

/// A 64×64 superblock has eight 8×8 blocks along each edge.
const SIDE: usize = 8;

/// State in raster order between superblocks and partition order within each one.
struct Tile<'a> {
    /// One plane of luma and two subsampled chroma planes.
    planes: [Plane<'a, u8>; 3],

    /// Prediction edges as the decoder sees them after quantization.
    reconstructed: Option<&'a mut Frame<u8>>,

    /// Quantizer index shared by every plane and block.
    quantizer: u8,

    /// This tile's column range, in 8×8 blocks.
    columns: Range<usize>,

    /// Height rounded up to whole 8×8 blocks.
    rows: usize,

    /// Traces along the top edge, two luma and two chroma per block column.
    above: Vec<Trace>,

    /// Traces to the left within this superblock row.
    left: [Trace; 4 * SIDE],

    /// Probabilities adapt within this tile only.
    cdfs: Cdfs,

    /// Arithmetic-coded part of the frame unit.
    writer: Writer<'a>,
}

/// Every superblock splits to 8×8. The lossless path reads neighbors directly from the source.
pub(crate) fn keyframe(
    frame: &Frame<u8>,
    quantizer: u8,
    reconstructed: Option<&mut Frame<u8>>,
    columns: Range<usize>,
    bytes: &mut Vec<u8>,
) -> Result<(), TryReserveError> {
    let rows = (frame.format().height as usize).div_ceil(8);
    let mut above = Vec::new();
    above.try_reserve_exact(4 * columns.end)?;
    above.resize(4 * columns.end, Trace::default());
    let mut tile = Tile {
        planes: array::from_fn(|index| frame.plane(index)),
        columns: columns.clone(),
        rows,
        above,
        left: [Trace::default(); 4 * SIDE],
        cdfs: Cdfs::new(quantizer),
        reconstructed,
        quantizer,
        writer: Writer::new(bytes),
    };
    for y in (0..rows).step_by(SIDE) {
        tile.left.fill(Trace::default());
        for x in columns.clone().step_by(SIDE) {
            tile.square(x, y, SIDE)?;
        }
    }
    tile.writer.finish()
}

impl Tile<'_> {
    /// A partial square has only two possible partitions, or just one
    /// at a corner. The other cases use the adaptive partition CDF.
    fn square(&mut self, x: usize, y: usize, side: usize) -> Result<(), TryReserveError> {
        let modes = &mut self.cdfs.modes;
        if side == 1 {
            self.writer
                .put(&mut modes.partition_8[0], Partition::Whole as usize)?;
            return self.block(x, y);
        }

        // Every adjacent block is 8×8, hence smaller than this square.
        let context = 2 * usize::from(x != self.columns.start) + usize::from(y != 0);
        let cdf = &mut modes.partition[side.ilog2() as usize - 1][context];
        let half = side / 2;
        let (right, below) = (x + half < self.columns.end, y + half < self.rows);
        match (right, below) {
            (true, true) => self.writer.put(cdf, Partition::Squares as usize)?,
            (true, false) => self.writer.binary(cdf.any(&Partition::CUT_ACROSS), true)?,
            (false, true) => self.writer.binary(cdf.any(&Partition::CUT_DOWN), true)?,
            (false, false) => {}
        }
        self.square(x, y, half)?;
        if right {
            self.square(x + half, y, half)?;
        }
        if below {
            self.square(x, y + half, half)?;
            if right {
                self.square(x + half, y + half, half)?;
            }
        }
        Ok(())
    }

    /// DC prediction, followed by one transform per plane, or four for lossless luma.
    fn block(&mut self, x: usize, y: usize) -> Result<(), TryReserveError> {
        let modes = &mut self.cdfs.modes;
        self.writer.put(&mut modes.is_empty[0], 0)?;
        self.writer.put(&mut modes.key_mode[0][0], 0)?;
        self.writer.put(&mut modes.chroma_mode_or_luma[0], 0)?;
        for (plane, &source) in self.planes.iter().enumerate() {
            let offset = [0, 2, 3][plane];
            if let Some(reconstructed) = self.reconstructed.as_deref_mut() {
                let output = reconstructed.stored_mut(plane);
                let (size, values) = cosine::encode(
                    source,
                    output,
                    plane,
                    x,
                    y,
                    x != self.columns.start,
                    self.quantizer,
                );
                let above = &mut self.above[4 * x + offset];
                let left = &mut self.left[4 * (y % SIDE) + offset];
                let count = if plane == 0 { 64 } else { 16 };
                let trace = self.writer.coefficients(
                    &mut self.cdfs,
                    plane,
                    size,
                    &values[..count],
                    *above,
                    *left,
                )?;
                *above = trace;
                *left = trace;
                continue;
            }
            let count = if plane == 0 { 2 } else { 1 };
            for row in 0..count {
                for column in 0..count {
                    let values = transform(
                        source,
                        4 * (x * count + column),
                        4 * (y * count + row),
                        x != self.columns.start || column != 0,
                    );
                    let above = &mut self.above[4 * x + offset + column];
                    let left = &mut self.left[4 * (y % SIDE) + offset + row];
                    let trace = self.writer.coefficients(
                        &mut self.cdfs,
                        plane,
                        TransformSize::T4x4,
                        &values,
                        *above,
                        *left,
                    )?;
                    *above = trace;
                    *left = trace;
                }
            }
        }
        Ok(())
    }
}

/// Lossless neighbors are exactly the input samples. Extend the last
/// visible row and column through the padded part of the frame.
fn transform(source: Plane<'_, u8>, x: usize, y: usize, has_left: bool) -> [i32; 16] {
    let sample = |x: usize, y: usize| padded(source, x, y);
    let (mut sum, mut count) = (0, 0);
    if y > 0 {
        sum += (0..4).map(|i| sample(x + i, y - 1)).sum::<i32>();
        count += 4;
    }
    if has_left {
        sum += (0..4).map(|i| sample(x - 1, y + i)).sum::<i32>();
        count += 4;
    }
    let prediction = if count == 0 {
        128
    } else {
        (sum + count / 2) / count
    };
    let columns: [[i32; 4]; 4] =
        array::from_fn(|i| forward(array::from_fn(|j| sample(x + i, y + j) - prediction)));
    let rows: [[i32; 4]; 4] = array::from_fn(|j| forward(columns.map(|column| column[j])));
    array::from_fn(|i| rows[i / 4][i % 4])
}

fn padded(source: Plane<'_, u8>, x: usize, y: usize) -> i32 {
    let row = source.row(y.min(source.height() - 1));
    i32::from(row[x.min(row.len() - 1)])
}

/// Reversible integer transform, the inverse of section 7.13.2.10.
/// The decoder's initial shift cancels the lossless quantizer step of 4.
fn forward([first, second, third, last]: [i32; 4]) -> [i32; 4] {
    let sum = first + second;
    let difference = last - third;
    let middle = (sum - difference) >> 1;
    let b = middle - second;
    let c = middle - third;
    [sum - c, c, difference + b, b]
}
