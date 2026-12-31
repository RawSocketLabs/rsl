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

/// What the next block needs from one of its neighbors.
#[derive(Clone, Copy, Default)]
struct Edge {
    /// Whether the entire residual was skipped.
    empty: bool,

    /// Two luma traces, then one for each chroma plane.
    traces: [Trace; 4],
}

/// State in raster order between superblocks and partition order within each one.
struct Tile<'a> {
    /// One plane of luma and two subsampled chroma planes.
    planes: [Plane<'a, u8>; 3],

    /// The previous decoded picture for inter prediction.
    reference: Option<&'a Frame<u8>>,

    /// Prediction edges as the decoder sees them after quantization.
    reconstructed: Option<&'a mut Frame<u8>>,

    /// Quantizer index shared by every plane and block.
    quantizer: u8,

    /// This tile's column range, in 8×8 blocks.
    columns: Range<usize>,

    /// Height rounded up to whole 8×8 blocks.
    rows: usize,

    /// Traces along the top edge, two luma and two chroma per block column.
    above: Vec<Edge>,

    /// Traces to the left within this superblock row.
    left: [Edge; SIDE],

    /// Probabilities adapt within this tile only.
    cdfs: Cdfs,

    /// Arithmetic-coded part of the frame unit.
    writer: Writer<'a>,
}

/// Every superblock splits to 8×8. The lossless path reads neighbors directly from the source.
pub(crate) fn picture(
    frame: &Frame<u8>,
    quantizer: u8,
    reference: Option<&Frame<u8>>,
    reconstructed: Option<&mut Frame<u8>>,
    columns: Range<usize>,
    bytes: &mut Vec<u8>,
) -> Result<(), TryReserveError> {
    let rows = (frame.format().height as usize).div_ceil(8);
    let mut above = Vec::new();
    above.try_reserve_exact(columns.end)?;
    above.resize(columns.end, Edge::default());
    let mut tile = Tile {
        planes: array::from_fn(|index| frame.plane(index)),
        columns: columns.clone(),
        rows,
        above,
        left: [Edge::default(); SIDE],
        reference,
        cdfs: Cdfs::new(quantizer),
        reconstructed,
        quantizer,
        writer: Writer::new(bytes),
    };
    for y in (0..rows).step_by(SIDE) {
        tile.left.fill(Edge::default());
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

    /// Prepare all three planes before writing the skip bit. An inter
    /// block with no residual needs neither transforms nor their traces.
    fn block(&mut self, x: usize, y: usize) -> Result<(), TryReserveError> {
        let inter = self.reference.is_some();
        let mut values = [[0; 64]; 3];
        for (plane, &source) in self.planes.iter().enumerate() {
            let reference = self.reference.map(|frame| frame.plane(plane));
            if let Some(reconstructed) = self.reconstructed.as_deref_mut() {
                let output = reconstructed.stored_mut(plane);
                values[plane] = cosine::encode(
                    source,
                    output,
                    reference,
                    plane,
                    (x, y),
                    x != self.columns.start,
                    self.quantizer,
                );
            } else {
                let count = if plane == 0 { 2 } else { 1 };
                for row in 0..count {
                    for column in 0..count {
                        let left = 4 * (x * count + column);
                        let top = 4 * (y * count + row);
                        let at = 16 * (row * count + column);
                        values[plane][at..at + 16].copy_from_slice(&transform(
                            source,
                            reference,
                            left,
                            top,
                            x != self.columns.start || column != 0,
                        ));
                    }
                }
            }
        }
        let empty = inter && values.iter().flatten().all(|&value| value == 0);
        let above = &mut self.above[x];
        let left = &mut self.left[y % SIDE];
        let context = usize::from(above.empty) + usize::from(left.empty);
        self.writer
            .put(&mut self.cdfs.modes.is_empty[context], usize::from(empty))?;
        if inter {
            self.writer
                .previous(&mut self.cdfs, x - self.columns.start, y)?;
        } else {
            self.writer.put(&mut self.cdfs.modes.key_mode[0][0], 0)?;
            self.writer
                .put(&mut self.cdfs.modes.chroma_mode_or_luma[0], 0)?;
        }
        above.empty = empty;
        left.empty = empty;
        if empty {
            above.traces.fill(Trace::default());
            left.traces.fill(Trace::default());
            return Ok(());
        }
        for (plane, values) in values.iter().enumerate() {
            let offset = [0, 2, 3][plane];
            let split = plane == 0 && self.quantizer == 0;
            let count = if split { 2 } else { 1 };
            let (size, area) = if plane == 0 && !split {
                (TransformSize::T8x8, 64)
            } else {
                (TransformSize::T4x4, 16)
            };
            for row in 0..count {
                for column in 0..count {
                    let at = area * (row * count + column);
                    let top = &mut above.traces[offset + column];
                    let west = &mut left.traces[offset + row];
                    let trace = self.writer.coefficients(
                        &mut self.cdfs,
                        plane,
                        size,
                        &values[at..at + area],
                        (*top, *west),
                        inter,
                    )?;
                    *top = trace;
                    *west = trace;
                }
            }
        }
        Ok(())
    }
}

impl Writer<'_> {
    /// All neighboring blocks also use a single LAST reference with
    /// identity global motion. At most two sides supply close matches.
    fn previous(&mut self, cdfs: &mut Cdfs, x: usize, y: usize) -> Result<(), TryReserveError> {
        let modes = &mut cdfs.inter;
        self.put(&mut modes.is_inter[0], 1)?;
        let neighbors = usize::from(x > 0) + usize::from(y > 0);
        let context = if neighbors == 0 { 1 } else { 2 };
        for step in [0, 2, 3] {
            self.put(&mut modes.single[context][step], 0)?;
        }
        self.put(&mut modes.not_new[[0, 3, 5][neighbors]], 1)?;
        self.put(&mut modes.not_global[0], 0)
    }
}

/// Lossless neighbors are exactly the input samples. Extend the last
/// visible row and column through the padded part of the frame.
fn transform(
    source: Plane<'_, u8>,
    reference: Option<Plane<'_, u8>>,
    x: usize,
    y: usize,
    has_left: bool,
) -> [i32; 16] {
    let sample = |x: usize, y: usize| padded(source, x, y);
    let prediction = if reference.is_none() {
        dc(x, y, has_left, 4, sample)
    } else {
        0
    };
    let residual = |i, j| {
        let expected = reference.map_or(prediction, |plane| padded(plane, x + i, y + j));
        sample(x + i, y + j) - expected
    };
    let columns: [[i32; 4]; 4] = array::from_fn(|i| forward(array::from_fn(|j| residual(i, j))));
    let rows: [[i32; 4]; 4] = array::from_fn(|j| forward(columns.map(|column| column[j])));
    array::from_fn(|i| rows[i / 4][i % 4])
}

/// Intra DC prediction from all available samples on the two edges.
fn dc(x: usize, y: usize, has_left: bool, width: u8, sample: impl Fn(usize, usize) -> i32) -> i32 {
    let mut sum = 0;
    let mut count = 0;
    if y > 0 {
        sum += (0..usize::from(width))
            .map(|i| sample(x + i, y - 1))
            .sum::<i32>();
        count += i32::from(width);
    }
    if has_left {
        sum += (0..usize::from(width))
            .map(|i| sample(x - 1, y + i))
            .sum::<i32>();
        count += i32::from(width);
    }
    if count == 0 {
        128
    } else {
        (sum + count / 2) / count
    }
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

#[cfg(test)]
#[test]
fn an_unchanged_inter_block_skips_the_entire_residual() {
    use super::symbols::Symbols;
    use media_picture::{Edges, Format, Layout};

    let format = Format::new(8, 8, Layout::Yuv420, 8);
    let frame = Frame::<u8>::new(format, Edges::default(), 96).expect("frame");
    let mut changed = frame.clone();
    changed.stored_mut(2).into_samples()[15] = 1;
    for (input, skipped) in [(&frame, true), (&changed, false)] {
        let mut bytes = Vec::new();
        picture(input, 0, Some(&frame), None, 0..1, &mut bytes).expect("tile");
        let mut symbols = Symbols::new(&bytes, true);
        let mut cdfs = Cdfs::new(0);
        assert_eq!(
            symbols.next(&mut cdfs.modes.partition_8[0]),
            Partition::Whole as usize
        );
        assert_eq!(symbols.is(&mut cdfs.modes.is_empty[0]), skipped);
    }
}
