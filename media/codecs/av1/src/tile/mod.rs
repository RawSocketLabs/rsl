//! Decodes the tiles of a frame: how they are cut into blocks, what each block says (section 5.11), and the samples that
//! this makes, including the filters over the whole picture (sections 7.11 to 7.17).

mod around;
mod block;
mod canvas;
mod cdfs;
mod coefficients;
pub(crate) mod encode;
mod filters;
mod grain;
mod info;
mod inter;
mod interpolate;
mod inverse;
mod known;
mod mask;
mod motion;
mod overlap;
mod palette;
mod partition;
mod predict;
mod reference;
mod residual;
mod restoration;
mod select;
mod size;
mod stack;
mod starts;
mod steps;
mod symbols;
mod tables;
mod temporal;
#[cfg(test)]
mod tests;
mod transform;
mod warp;

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::array;
use core::ops::{Range, Shl, Shr};

use media_picture::{Edges, Frame as Canvas, Picture};

use crate::frame::{Frame, Segment, Transforms};
use crate::tile::around::Place;
use crate::tile::block::Blocks;
use crate::tile::canvas::Area;
pub(crate) use crate::tile::canvas::Pixel;
use crate::tile::cdfs::Cdfs;
use crate::tile::coefficients::{Edge, Values};
use crate::tile::filters::Work;
use crate::tile::known::Known;
use crate::tile::palette::Indexes;
pub(crate) use crate::tile::reference::Kept;
use crate::tile::reference::References;
use crate::tile::restoration::{Last, Units};
use crate::tile::size::{BlockSize, TransformSize, halvings};
use crate::tile::symbols::Symbols;
use crate::tile::transform::TransformKind;
use crate::{Error, Sequence};

/// What all tiles of a frame say about it.
#[derive(Debug)]
pub(crate) struct State<S> {
    /// Its samples. All planes go on to the end of the last square of 64x64 samples of brightness, as transforms do.
    pub(crate) picture: Canvas<S>,

    /// Its blocks.
    blocks: Blocks,

    /// The inputs from previous frames and what will pass to later ones.
    references: References,

    /// Scratch space for predictions from one or two references.
    predictions: inter::Predictions,

    /// Which strengths of the directional filter each square of 64x64 samples has, row by row (`cdef_idx`). `None` stands
    /// for those without any values, which aren't filtered.
    cdef: Vec<Option<u8>>,

    /// How the squares of each plane are restored.
    units: [Option<Units>; 3],

    /// Already reserved for the filters that run once all tiles are there.
    work: Work<S>,

    /// Whether a lost part of a tile has no blocks to filter.
    has_gaps: bool,

    /// What the transforms at the lower edge left behind, over the whole width.
    above: Edge,
}

/// Reserves space for a table or samples and charges it to the frame before allocating.
fn buffer<T: Clone>(length: usize, value: T, left: &mut u64) -> Result<Vec<T>, Error> {
    let bytes = length as u64 * size_of::<T>() as u64;
    *left = left.checked_sub(bytes).ok_or(Error::OverLimit(*left))?;
    let mut entries = Vec::new();
    entries
        .try_reserve_exact(length)
        .map_err(|_| Error::Memory)?;
    entries.resize(length, value);
    Ok(entries)
}

impl Frame {
    /// Space every frame needs for its blocks and the traces of coefficients above them.
    pub(crate) fn block_bytes(&self) -> u64 {
        Blocks::most(&self.size) + Edge::bytes(self.size.columns())
    }
}

impl<S: Pixel> State<S> {
    /// That of a frame before its first tile, which can take `most` bytes, with all that its blocks can need later. Only
    /// small parts of a fixed size are not counted.
    pub(crate) fn start(
        frame: &Frame,
        slots: &[Option<Arc<Kept>>; 8],
        most: u64,
        is_camera: bool,
    ) -> Result<Self, Error> {
        let size = &frame.size;
        let squares = if frame.cdef.is_some() {
            size.columns().div_ceil(16) * size.rows().div_ceil(16)
        } else {
            0
        };
        let mut left = most
            .checked_sub(frame.block_bytes())
            .ok_or(Error::OverLimit(most))?;
        let references = References::new(frame, slots, &mut left, is_camera)?;
        let predictions = inter::Predictions::new(frame, &mut left)?;
        let splits = if (frame.has_block_copy || frame.inter.is_some())
            && frame.transforms == Transforms::Any
        {
            let count = size.rows() as usize * size.columns() as usize;
            buffer(count, TransformSize::T4x4, &mut left)?
        } else {
            Vec::new()
        };
        let cdef = buffer(squares as usize, None, &mut left)?;
        let units = Units::of(frame, &mut left)?;
        let work = Work::new(frame, &mut left)?;
        let layout = frame.sequence.layout;
        let format = frame.format();

        // Decode in the left part of the output when the picture is coded narrower.
        let hidden = Edges {
            right: size
                .coded_width
                .next_multiple_of(64)
                .saturating_sub(format.width),
            bottom: format.height.next_multiple_of(64) - format.height,
            ..Edges::default()
        };
        let picture = Canvas::new(format, hidden, left).map_err(|error| match error {
            media_picture::Error::TooLarge(most) => Error::OverLimit(most),
            _ => Error::Memory,
        })?;
        let blocks = Blocks::new(&frame.size, splits)?;
        Ok(Self {
            picture,
            references,
            predictions,
            cdef,
            units,
            work,
            has_gaps: false,
            above: Edge::new(
                blocks.columns as usize,
                array::from_fn(|plane| halvings(layout, plane).0),
            ),
            blocks,
        })
    }

    /// Starts an independent picture.
    #[cfg(test)]
    pub(crate) fn new(frame: &Frame, most: u64) -> Result<Self, Error> {
        Self::start(frame, &Default::default(), most, false)
    }

    /// Decodes one independently selected camera tile (section 7.3.2). Nothing is filtered
    /// or saved for another frame, and even a bad tile releases its anchor immediately.
    pub(crate) fn camera_tile(
        &mut self,
        frame: &Arc<Frame>,
        number: u32,
        data: &[u8],
        anchor: &Picture,
        output: &mut Canvas<S>,
    ) -> Result<(), Error> {
        let (rows, columns) = frame.tiles.place(number);
        let (x, y) = (4 * columns.start, 4 * rows.start);
        self.blocks.reset_tile(rows, columns);
        self.references.frames[0] = Some(Kept::anchor(frame, anchor));
        let mut tile = Tile::new(frame, self, number, data);
        tile.is_camera = true;
        let result = tile.decode_blocks().and_then(|()| tile.symbols.finish());
        self.references.frames[0] = None;
        result?;

        let layout = frame.sequence.layout;
        for plane in 0..layout.planes() {
            let (dx, dy) = layout.step(plane);
            let column = (x / dx) as usize;
            let source = self.picture.plane(plane).rows().skip((y / dy) as usize);
            let mut destination = output.stored_mut(plane);
            for (to, from) in destination.rows_mut().zip(source) {
                to.copy_from_slice(&from[column..][..to.len()]);
            }
        }
        Ok(())
    }

    /// Makes a tile gray.
    pub(crate) fn blank_tile(&mut self, frame: &Frame, number: u32) {
        let (rows, columns) = frame.tiles.place(number);
        self.blank(frame, rows, columns);
    }

    /// Makes a part of the picture gray, whose place is in units of 4 samples.
    fn blank(&mut self, frame: &Frame, rows: Range<u32>, columns: Range<u32>) {
        self.has_gaps = true;
        let middle = S::of(1_i32.shl(frame.sequence.bits - 1));
        for plane in 0..frame.sequence.layout.planes() {
            let (x, y) = halvings(frame.sequence.layout, plane);
            let part = |units: &Range<u32>, halving: u8| {
                4 * units.start.shr(halving) as usize
                    ..4 * units.end.div_ceil(1_u32.shl(halving)) as usize
            };
            let (rows, columns) = (part(&rows, y), part(&columns, x));
            let mut samples = self.picture.stored_mut(plane);
            for row in samples.rows_mut().skip(rows.start).take(rows.len()) {
                row[columns.clone()].fill(middle);
            }
        }
        if frame.size.superres_denominator != 8 {
            self.blocks.lose(rows, columns);
        }
    }

    /// The samples of a transform.
    fn area(&mut self, plane: usize, bits: u8, at: &Place) -> Area<'_, S> {
        let plane = self.picture.stored_mut(plane);
        let stride = plane.stride();
        Area {
            samples: &mut plane.into_samples()[at.row * stride + at.column..],
            stride,
            width: at.width,
            height: at.height,
            bits: bits.into(),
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
pub(crate) struct Tile<'a, S> {
    frame: &'a Frame,

    /// Only `LAST_FRAME` can supply inter prediction in a camera tile.
    is_camera: bool,

    segments: Segments,

    state: &'a mut State<S>,

    symbols: Symbols<'a>,

    cdfs: Box<Cdfs>,

    /// Tile index in row order.
    number: u32,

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

    /// Luma transform kinds that the color planes of the same 64x64 area can use (`TxTypes`).
    luma_kinds: [[TransformKind; 16]; 16],

    /// Which color of its palettes each sample of the block has, for brightness and for color.
    indexes: [Indexes; 2],

    /// The row and the column of the superblock that is read, in units of 4 samples.
    top: (u32, u32),

    /// What is known of it in each plane.
    known: [Known; 3],

    /// The row and the column where the last transform of brightness ends, in samples (`MaxLumaH` and `MaxLumaW`).
    bright: (usize, usize),
}

impl<'a, S: Pixel> Tile<'a, S> {
    /// The tile with a number, of which `bytes` are the data.
    pub(crate) fn new(
        frame: &'a Frame,
        state: &'a mut State<S>,
        number: u32,
        bytes: &'a [u8],
    ) -> Self {
        let (rows, columns) = frame.tiles.place(number);
        let sequence: &Sequence = &frame.sequence;
        let side = if sequence.has_large_blocks { 32 } else { 16 };
        state
            .above
            .clear(3, &(columns.start as usize..columns.end as usize));
        Self {
            segments: Segments::of(frame),
            is_camera: false,
            cdfs: state.references.probabilities(),
            state,
            symbols: Symbols::new(bytes, frame.is_adaptive),
            number,
            top: (rows.start, columns.start),
            rows,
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
            luma_kinds: [[TransformKind::COSINES; 16]; 16],
            indexes: [Indexes::new(), Indexes::new()],
            known: [Known::new(); 3],
            bright: (0, 0),
            frame,
        }
    }

    /// Decodes all of it (`decode_tile`). From where it can't be read any more, it is gray.
    pub(crate) fn decode(mut self) -> Result<(), Error> {
        self.decode_blocks().inspect_err(|_| {
            let side = if self.frame.sequence.has_large_blocks {
                32
            } else {
                16
            };
            let (row, column) = self.top;
            let below = (row + side).min(self.rows.end);
            self.state
                .blank(self.frame, row..below, column..self.columns.end);
            self.state
                .blank(self.frame, below..self.rows.end, self.columns.clone());
        })?;
        self.symbols.finish()?;
        self.state.references.save(self.number, self.cdfs);
        Ok(())
    }

    /// Decodes all its blocks.
    fn decode_blocks(&mut self) -> Result<(), Error> {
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
                self.start_superblock(width, (row, column));
                self.read_partition(size, row, column)?;
                self.symbols.check()?;
            }
        }
        Ok(())
    }

    /// Notes which samples are known before the superblock at `top`, which has `side` units along each edge
    /// (`clear_block_decoded_flags`).
    fn start_superblock(&mut self, side: u32, top: (u32, u32)) {
        self.top = top;
        let layout = self.frame.sequence.layout;
        for (plane, known) in self.known.iter_mut().enumerate() {
            let (x, y) = halvings(layout, plane);
            // Its last unit of color may be halfway out of the tile.
            let across = (self.columns.end - top.1).shr(x);
            let down = (self.rows.end - top.0).shr(y);
            known.start((side.shr(x), side.shr(y)), across, down);
        }
    }
}
