//! Reads the tiles of a frame: how they are cut into blocks, and what each block says (section 5.11).

mod block;
mod cdfs;
mod coefficients;
mod info;
mod palette;
mod partition;
mod residual;
mod restoration;
mod size;
mod starts;
mod symbols;
#[cfg(test)]
mod tests;
mod transform;

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::array;
use core::ops::Range;

use crate::frame::{Frame, Segment};
use crate::tile::block::Blocks;
use crate::tile::cdfs::Cdfs;
use crate::tile::coefficients::{Edge, Values};
use crate::tile::palette::Indexes;
use crate::tile::restoration::{Last, Units};
use crate::tile::size::{BlockSize, halvings};
use crate::tile::symbols::Symbols;
use crate::{Error, Sequence};

/// What all tiles of a frame say about it.
#[derive(Debug)]
pub(crate) struct State {
    /// Its blocks.
    blocks: Blocks,

    /// Which strengths of the directional filter each square of 64x64 samples has, row by row (`cdef_idx`). `None` stands
    /// for those without any values, which aren't filtered.
    cdef: Vec<Option<u8>>,

    /// How the squares of each plane are restored.
    units: [Option<Units>; 3],

    /// What the transforms at the lower edge left behind, over the whole width.
    above: Edge,
}

impl State {
    /// That of a frame before its first tile. It has 4 bytes for every 16 samples and later one [`Block`](block::Block) for
    /// each block, so whoever calls this has to limit how large a frame may be.
    pub(crate) fn new(frame: &Frame) -> Self {
        let layout = frame.sequence.layout;
        let blocks = Blocks::new(&frame.size);
        let squares = blocks.columns.div_ceil(16) * blocks.rows.div_ceil(16);
        Self {
            cdef: vec![None; squares as usize],
            units: Units::of(frame),
            above: Edge::new(
                blocks.columns as usize,
                array::from_fn(|plane| halvings(layout, plane).0),
            ),
            blocks,
        }
    }
}

/// What the segments of a frame are like, as far as its tiles need it.
struct Segments {
    all: [Segment; 8],

    /// The highest one that is different from the frame, if blocks say to which one they belong (`LastActiveSegId`).
    last: Option<u8>,

    /// Whether they do so before anything else (`SegIdPreSkip`).
    are_first: bool,
}

impl Segments {
    fn of(frame: &Frame) -> Self {
        let all = frame.segments();
        let decides = |segment: &Segment| {
            segment.reference.is_some() || segment.is_skipped || segment.is_global
        };
        let differs = |segment: &Segment| {
            let has_filter = segment.loop_filter.iter().any(Option::is_some);
            decides(segment) || segment.quantizer.is_some() || has_filter
        };
        let last = (0_u8..).zip(&all).filter(|(_, segment)| differs(segment));
        let last = last.map(|(number, _)| number).last().unwrap_or(0);
        Self {
            are_first: all.iter().any(decides),
            last: frame.segmentation.map(|_| last),
            all,
        }
    }
}

/// A tile while it is read.
pub(crate) struct Tile<'a> {
    frame: &'a Frame,

    segments: Segments,

    state: &'a mut State,

    symbols: Symbols<'a>,

    cdfs: Box<Cdfs>,

    /// The rows of the frame that it has, in units of 4 samples.
    rows: Range<u32>,

    /// Its columns in the same units.
    columns: Range<u32>,

    /// What the transforms to the left left behind, over the height of a superblock.
    left: Edge,

    /// The index of the quantizer for the next blocks (`CurrentQIndex`).
    quantizer: u8,

    /// By how much the strengths of the loop filter are changed for the next blocks (`DeltaLF`).
    filter_changes: [i8; 4],

    /// Whether the next block may change these two (`ReadDeltas`).
    may_change: bool,

    /// The last weights of the filters that restore each plane.
    last: [Last; 3],

    /// The values of the transform that is read.
    values: Box<Values>,

    /// Which color of its palettes each sample of the block has, for brightness and for color.
    indexes: [Indexes; 2],
}

impl<'a> Tile<'a> {
    /// The tile with a number, of which `bytes` are the data.
    pub(crate) fn new(
        frame: &'a Frame,
        state: &'a mut State,
        number: u32,
        bytes: &'a [u8],
    ) -> Self {
        let tiles = &frame.tiles;
        let number = number as usize;
        let across = tiles.columns.len() - 1;
        let part = |starts: &[u32], at: usize| starts[at]..starts[at + 1];
        let columns = part(&tiles.columns, number % across);
        let sequence: &Sequence = &frame.sequence;
        let side = if sequence.has_large_blocks { 32 } else { 16 };
        state
            .above
            .clear(3, &(columns.start as usize..columns.end as usize));
        Self {
            segments: Segments::of(frame),
            state,
            symbols: Symbols::new(bytes, frame.is_adaptive),
            cdfs: Box::new(Cdfs::new(frame.quantizer.base)),
            rows: part(&tiles.rows, number / across),
            columns,
            left: Edge::new(
                side,
                array::from_fn(|plane| halvings(sequence.layout, plane).1),
            ),
            quantizer: frame.quantizer.base,
            filter_changes: [0; 4],
            may_change: false,
            last: [Last::START; 3],
            values: Box::new(Values::new()),
            indexes: [Indexes::new(), Indexes::new()],
            frame,
        }
    }

    /// Reads all of it (`decode_tile`).
    pub(crate) fn read(mut self) -> Result<(), Error> {
        let sequence = &self.frame.sequence;
        let size = if sequence.has_large_blocks {
            BlockSize::B128x128
        } else {
            BlockSize::B64x64
        };
        let (width, _) = size.units();
        for row in self.rows.clone().step_by(width as usize) {
            self.left.clear(3, &(0..width as usize));
            for column in self.columns.clone().step_by(width as usize) {
                self.may_change = self.frame.quantizer_change.is_some();
                let part = (row..row + width, column..column + width);
                for (plane, units) in self.state.units.iter_mut().enumerate() {
                    if let Some(units) = units {
                        let last = &mut self.last[plane];
                        let modes = &mut self.cdfs.modes;
                        units.read(
                            &mut self.symbols,
                            modes,
                            last,
                            self.frame,
                            plane,
                            part.clone(),
                        );
                    }
                }
                self.read_partition(size, row, column)?;
            }
        }
        self.symbols.finish()
    }
}
