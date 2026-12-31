//! Picture assembly and entropy state at subset boundaries (6.3.1,
//! 7.3.8.1, 9.3.2.1). Only complete pictures leave this module.

use media_picture::{Frame, Sample};

use super::buffer::{Buffer, Lists, Order};
use super::map::{Ctb, Map};
use super::quantizer::Quantizer;
use super::tree::{Scratch, Trees};
use super::{Arithmetic, Block, Cabac, Contexts};
use crate::tiles::span;
use crate::{Error, Kind, Resolved, ScalingLists, Segment, Slice, SliceKind, Unit};

/// Invariants that apply to every segment of the same picture.
#[derive(PartialEq, Eq)]
struct Header {
    /// Coded unit type, including leading and reference distinctions.
    kind: Kind,

    /// Temporal sublayer.
    temporal: u8,

    /// Active picture parameter set ID.
    picture: u8,

    /// Random access discard flag.
    discard: bool,
}

impl Header {
    fn new(unit: &Unit<'_>, segment: &Segment<'_, '_>) -> Self {
        Self {
            kind: unit.kind,
            temporal: unit.temporal,
            picture: segment.sets.picture.id,
            discard: segment.no_output_of_prior_pics,
        }
    }
}

/// A picture in tile scan order. The previous row and previous segment
/// have independent entropy snapshots, but no bit reader is retained.
pub(super) struct Pending<S> {
    /// Reconstructed samples.
    pub(super) frame: Frame<S>,

    /// First segment's presentation time.
    pub(super) time: Option<i64>,

    /// Reference marking and output limits from the first slice.
    pub(super) order: Order,

    /// Per-picture fields.
    header: Header,

    /// Last independent slice header.
    pub(super) slice: Slice,

    /// Buffer slot selected for temporal prediction by any inter slice.
    collocated: Option<u8>,

    /// Raster address of the start of that slice.
    start: u32,

    /// Next required CTB in tile scan order.
    next: u32,

    /// Final QP of the preceding CTB.
    qp: i8,

    /// Adaptive state at the end of the preceding subset.
    state: Contexts,

    /// Raster address and adaptive state after the second CTB of a row.
    row: Option<(u32, Contexts)>,

    /// Block metadata through the last coded CTB.
    pub(super) map: Map,

    /// Total sample and block allocations for this picture.
    pub(super) bytes: u64,
}

impl<S: Sample> Pending<S> {
    pub(super) fn new(
        unit: &Unit<'_>,
        segment: &mut Segment<'_, '_>,
        time: Option<i64>,
        order: Order,
        most: u64,
    ) -> Result<Self, Error> {
        let sets = &segment.sets;
        let s = sets.sequence;
        if s.has_separate_planes {
            return Err(Error::Unsupported("separate colour planes"));
        }
        // The slice reader rejects unsupported coding tools. Reserved
        // extension_data_flag values are ignored (7.4.3.2.1, 7.4.3.3.1).
        let slice = segment.slice.take().ok_or(Error::Value("first slice"))?;
        let format = s.format().ok_or(Error::Value("conformance window"))?;
        let rows = if s.sao_enabled {
            2 * u64::from(s.width) * size_of::<S>() as u64
        } else {
            0
        };
        let most = most
            .checked_sub(rows)
            .ok_or(Error::Limit("SAO row storage"))?;
        let map = Map::new(sets, most)?;
        let frame =
            Frame::<S>::new(format, s.hidden, most - map.bytes()).map_err(|err| match err {
                media_picture::Error::Memory => Error::Allocation,
                media_picture::Error::TooLarge(_) => Error::Limit("picture storage"),
                _ => Error::Value("picture format"),
            })?;
        let mut bytes = map.bytes() + rows;
        for c in 0..format.layout.planes() {
            bytes += frame.stored(c).samples().len() as u64 * size_of::<S>() as u64;
        }
        Ok(Self {
            frame,
            time,
            order,
            header: Header::new(unit, segment),
            collocated: None,
            start: 0,
            next: 0,
            qp: slice.qp,
            state: Contexts::new(&slice),
            row: None,
            slice,
            map,
            bytes,
        })
    }

    /// Returns true after the last CTB. Every failure discards this
    /// picture in the caller, including both entropy snapshots.
    pub(super) fn read(
        &mut self,
        unit: &Unit<'_>,
        segment: &mut Segment<'_, '_>,
        buffer: &Buffer,
        available: u64,
    ) -> Result<bool, Error> {
        let sets = &segment.sets;
        let grid = &sets.grid;
        if Header::new(unit, segment) != self.header
            || grid.raster(self.next) != Some(segment.address)
        {
            return Err(Error::Value("slice segment order"));
        }
        if let Some(slice) = segment.slice.take() {
            if slice.poc_lsb != self.slice.poc_lsb
                || slice.output != self.slice.output
                || slice.temporal_mvp != self.slice.temporal_mvp
                || slice.references != self.slice.references
            {
                return Err(Error::Value("inconsistent slice headers"));
            }
            let previous = grid
                .raster(self.next - 1)
                .ok_or(Error::Value("slice start"))?;
            let first = self.map.trees[self.start as usize].tile;
            if self.map.trees[previous as usize].tile != first
                && segment.address != Tile::new(sets, segment.address).start
            {
                return Err(Error::Value("partial tile in multi-tile slice"));
            }
            self.start = segment.address;
            self.qp = slice.qp;
            self.row = None;
            self.state = Contexts::new(&slice);
            self.slice = slice;
        }
        if self.slice.kind != SliceKind::I {
            self.bytes += self.map.enable_motion(available - self.bytes)?;
        }
        let lists = self.order.lists(buffer, self.slice.prediction.as_ref())?;

        // A slice can switch lists or reorder them, but all inter slices
        // must base temporal prediction on the same picture (7.4.7.1).
        if let Some((list, index)) = self.slice.prediction.as_ref().and_then(|p| p.collocated) {
            let slot = lists.slots[usize::from(list)][usize::from(index)];
            if self.collocated.replace(slot).is_some_and(|old| old != slot) {
                return Err(Error::Value("inconsistent collocated picture"));
            }
        }
        if sets.picture.entropy_sync
            && segment.address / grid.width() != self.start / grid.width()
            && grid
                .columns()
                .binary_search(&(self.start % grid.width()))
                .is_err()
        {
            return Err(Error::Value("wavefront slice spans rows"));
        }
        let defaults;
        let scaling = if !sets.sequence.scaling_enabled {
            None
        } else if let Some(lists) = sets
            .picture
            .scaling
            .as_deref()
            .or(sets.sequence.scaling.as_deref())
        {
            Some(lists)
        } else {
            defaults = ScalingLists::default();
            Some(&defaults)
        };
        let mut scratch = Scratch::new();
        let count = segment.entries().len();
        for (index, bytes) in segment.subsets().enumerate() {
            let rs = grid.raster(self.next).ok_or(Error::Value("extra subset"))?;
            let tile = Tile::new(sets, rs);
            let last = index + 1 == count;
            self.subset(
                sets,
                Subset {
                    bytes,
                    tile: &tile,
                    last,
                },
                &lists,
                scaling,
                &mut scratch,
            )?;

            // A segment crossing a tile edge must cover every tile it enters.
            let first = self.map.trees[segment.address as usize].tile;
            if tile.start != first && (segment.address != first || (last && self.next != tile.end))
            {
                return Err(Error::Value("partial tile in multi-tile segment"));
            }
            let start = self.map.trees[self.start as usize].tile;
            if tile.start != start && self.start != start {
                return Err(Error::Value("partial tile in multi-tile slice"));
            }
        }
        if self.next != grid.ctbs() {
            return Ok(false);
        }
        super::deblock::apply(&mut self.frame, sets, &self.map);
        super::sao::apply(&mut self.frame, sets, &self.map)?;
        Ok(true)
    }

    fn subset(
        &mut self,
        sets: &Resolved<'_>,
        subset: Subset<'_>,
        lists: &Lists<'_>,
        scaling: Option<&ScalingLists>,
        scratch: &mut Scratch,
    ) -> Result<(), Error> {
        let Subset { bytes, tile, last } = subset;
        let sync = sets.picture.entropy_sync;
        let width = sets.grid.width();
        let mut x = tile.x;
        let mut y = tile.y;
        let first = y * width + x;
        let row_start = x == tile.left;
        if first == tile.start || (sync && row_start) {
            self.qp = self.slice.qp;
            let above = if sync && first != tile.start && tile.width > 1 {
                self.row.take().filter(|(rs, _)| *rs == first - width + 1)
            } else {
                None
            };
            self.state = above.map_or_else(|| Contexts::new(&self.slice), |(_, state)| state);
        }
        let slice = sets
            .grid
            .tile_scan(self.start)
            .ok_or(Error::Value("slice address"))?;
        let mut trees = Trees {
            cabac: Cabac {
                bins: Arithmetic::new(bytes)?,
                ctx: &mut self.state,
            },
            sets,
            slice: &self.slice,
            lists,
            scaling,
            qp: Quantizer::new(self.qp),
            frame: &mut self.frame,
            map: &mut self.map,
            scratch,
        };
        loop {
            let rs = y * width + x;
            let index = rs as usize;
            let log = trees.map.log;
            trees.map.trees[index] = Ctb {
                slice,
                tile: tile.start,
                across: self.slice.filter_across_slices,
                deblock: self.slice.deblocking_div2,
                ..Ctb::default()
            };
            trees.map.trees[index].sao = trees.cabac.sao(sets, &self.slice, trees.map, index)?;
            trees.coding(Block {
                x: (x as usize) << log,
                y: (y as usize) << log,
                log,
            })?;
            if sync && x == tile.left + 1 {
                self.row = Some((rs, trees.cabac.ctx.clone()));
            }
            self.next += 1;
            let end = trees.cabac.bins.terminate()?;
            x += 1;
            let row_end = x == tile.left + tile.width;
            let boundary = self.next == tile.end || (sync && row_end);
            if end || boundary {
                if end != last || (!end && !trees.cabac.bins.terminate()?) {
                    return Err(Error::Value("slice subset termination"));
                }
                trees.cabac.bins.finish(last)?;
                self.qp = trees.qp.value;
                return Ok(());
            }
            if row_end {
                x = tile.left;
                y += 1;
            }
        }
    }
}

/// One entropy-coded partition of a segment.
#[derive(Clone, Copy)]
struct Subset<'a> {
    /// Entropy payload including the alignment bits.
    bytes: &'a [u8],

    /// Tile containing the start of the subset.
    tile: &'a Tile,

    /// Whether to expect a slice segment termination bin.
    last: bool,
}

/// Address and bounds at the start of one subset.
struct Tile {
    /// Horizontal CTB position.
    x: u32,

    /// Vertical CTB position.
    y: u32,

    /// Left column in picture coordinates.
    left: u32,

    /// Columns of CTBs.
    width: u32,

    /// First raster address of the tile.
    start: u32,

    /// First tile scan address after the tile.
    end: u32,
}

impl Tile {
    fn new(sets: &Resolved<'_>, rs: u32) -> Self {
        let grid = &sets.grid;
        let x = rs % grid.width();
        let y = rs / grid.width();
        let (left, width) = span(grid.columns(), x);
        let (top, height) = span(grid.rows(), y);
        let start = top * grid.width() + left;
        let end = top * grid.width() + (left + width) * height;
        Self {
            x,
            y,
            left,
            width,
            start,
            end,
        }
    }
}
