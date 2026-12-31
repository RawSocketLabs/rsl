//! Random access to large scale tiles (section 7.3).

use alloc::sync::Arc;
use core::fmt;

use media_picture::{Edges, Format, Frame as Canvas, Picture};

use super::{Decoder, Samples};
use crate::{Error, Frame, FrameKind, Headers, Kind, TileEntry, TileList, Unit};

/// The workspace for a camera frame. Entries can be decoded independently, in any order.
/// Each result covers just the tile at [`TileEntry::destination`]. Leave the other cells
/// of the output grid alone, including any that the list does not fill.
///
/// ```no_run
/// use media_av1::{Decoder, Error, Unit};
/// use media_picture::Picture;
///
/// # fn example(decoder: &mut Decoder, header: &Unit<'_>, list: &Unit<'_>, anchors: &[Picture]) -> Result<(), Error> {
/// // Decode only the second tile, even when the first one uses a different anchor.
/// let mut camera = decoder.camera(header)?;
/// if let Some(mut tiles) = camera.list(list)? {
///     if let Some(entry) = tiles.nth(1) {
///         let picture = camera.decode(&entry, anchors)?;
///         println!("{:?} at {:?}", picture.format(), entry.destination);
///     }
/// }
/// # Ok(())
/// # }
/// ```
pub struct Camera<'a> {
    /// The operating point of the original stream.
    headers: &'a Headers,

    /// Describes the whole camera view.
    frame: Arc<Frame>,

    /// Reused across entries and lists.
    samples: Samples,

    /// The size and layout of one decoded tile.
    format: Format,

    /// Space set aside for one result.
    bytes: u64,
}

impl Decoder {
    /// Reads a camera frame header instead of giving it to [`push`](Self::push). First give
    /// the decoder the sequence header and any frames whose saved tables this header needs.
    /// The application supplies the anchor pictures when decoding each entry.
    ///
    /// Charges the camera workspace and one output tile to this decoder's limit. The caller
    /// owns the anchors and any results it keeps. Dropping the camera leaves the decoder
    /// as it was before reading this header.
    ///
    /// # Errors
    ///
    /// If a frame is unfinished, this is not a selected camera header, its primary reference
    /// is unavailable or damaged, or there is too little memory.
    pub fn camera(&mut self, header: &Unit<'_>) -> Result<Camera<'_>, Error> {
        let frame = self.headers.camera(header)?;
        let format = frame.camera_format()?;
        let bytes = (0..format.layout.planes())
            .map(|plane| {
                let (dx, dy) = format.layout.step(plane);
                u64::from(format.width / dx)
                    * u64::from(format.height / dy)
                    * u64::from(format.luma_bits.div_ceil(8))
            })
            .sum();
        let left = self
            .most
            .saturating_sub(self.bytes())
            .checked_sub(bytes)
            .ok_or(Error::OverLimit(self.most))?;
        let samples = self.samples(&frame, left, true)?;
        Ok(Camera {
            headers: &self.headers,
            frame,
            samples,
            format,
            bytes,
        })
    }
}

impl Camera<'_> {
    /// The dimensions and sample layout of each output tile.
    #[must_use]
    pub const fn tile_format(&self) -> Format {
        self.format
    }

    /// Reads a tile list, checking all source coordinates against the camera grid.
    /// Returns `None` for a layer outside the first operating point.
    ///
    /// # Errors
    ///
    /// If the unit is not a tile list or a selected list is malformed.
    pub fn list<'a>(&self, unit: &Unit<'a>) -> Result<Option<TileList<'a>>, Error> {
        if unit.kind != Kind::TileList {
            return Err(Error::Value("tile list unit"));
        }
        if !self.headers.is_wanted(unit.layer) {
            return Ok(None);
        }
        let list = TileList::new(unit.body)?;
        for entry in list.clone() {
            self.number(&entry)?;
        }
        Ok(Some(list))
    }

    /// Decodes one entry using the anchor at [`TileEntry::anchor`]. Supply up to 128 clean
    /// pictures in camera order, with the camera's dimensions, sampling and bit depth.
    /// Samples use one byte at 8 bits and two bytes at 10 or 12 bits. An error affects only
    /// this entry.
    ///
    /// # Errors
    ///
    /// If the coordinates or anchor are invalid, the tile is broken, or allocation fails.
    pub fn decode(&mut self, entry: &TileEntry<'_>, anchors: &[Picture]) -> Result<Picture, Error> {
        let number = self.number(entry)?;
        if !(1..=65_536).contains(&entry.data.len()) {
            return Err(Error::Value("camera tile length"));
        }
        if anchors.len() > 128 {
            return Err(Error::Value("anchor count"));
        }
        let anchor = anchors
            .get(usize::from(entry.anchor))
            .ok_or(Error::NoReference)?;
        let actual = anchor.format();
        let expected = self.frame.format();
        if actual.width != expected.width
            || actual.height != expected.height
            || actual.layout != expected.layout
            || actual.luma_bits != expected.luma_bits
            || actual.chroma_bits != expected.chroma_bits
            || matches!(anchor, Picture::Eight(_)) != (expected.luma_bits == 8)
        {
            return Err(Error::Value("anchor format"));
        }
        match &mut self.samples {
            Samples::Eight(state) => {
                let mut tile = Canvas::new(self.format, Edges::default(), self.bytes)
                    .map_err(|_| Error::Memory)?;
                state.camera_tile(&self.frame, number, entry.data, anchor, &mut tile)?;
                Ok(tile.into())
            }
            Samples::Sixteen(state) => {
                let mut tile = Canvas::new(self.format, Edges::default(), self.bytes)
                    .map_err(|_| Error::Memory)?;
                state.camera_tile(&self.frame, number, entry.data, anchor, &mut tile)?;
                Ok(tile.into())
            }
        }
    }

    /// Recheck independently of the list. Entries can come from another camera.
    fn number(&self, entry: &TileEntry<'_>) -> Result<u32, Error> {
        let (across, down) = self.frame.tiles.grid();
        let (column, row) = (u32::from(entry.column), u32::from(entry.row));
        if column >= across || row >= down {
            return Err(Error::Value("anchor tile coordinates"));
        }
        Ok(row * across + column)
    }
}

impl Frame {
    /// Validates the restrictions specific to section 7.3.1 before allocating any samples.
    fn camera_format(&self) -> Result<Format, Error> {
        let sequence = &self.sequence;
        if sequence.is_still
            || sequence.has_superres
            || sequence.order_hint_bits != 0
            || sequence.has_grain
            || sequence.timing.is_some()
            || sequence.model.is_some()
            || sequence.has_initial_delay
            || sequence.has_restoration
            || sequence.has_cdef
            || sequence.is_gray()
        {
            return Err(Error::Value("camera sequence"));
        }
        if self.kind != FrameKind::Inter
            || !self.is_shown
            || self.is_error_resilient
            || self.is_adaptive
            || self.keeps_probabilities
            || self.filter_change.is_some()
            || self.quantizer_change.is_some()
            || self.has_size
            || self.refreshes != 0
            || self
                .inter
                .as_ref()
                .is_none_or(|inter| inter.has_projected_motion || inter.has_pairs)
            || self.segmentation.is_some_and(|s| s.is_temporal)
            || self.loop_filter.levels != [0, 0]
        {
            return Err(Error::Value("camera frame"));
        }

        // Every tile spans whole superblocks, including the last row and column.
        let height = if sequence.has_large_blocks { 32 } else { 16 };
        let width = self.tiles.columns[1];
        if self.size.width != self.size.columns() * 4
            || self.size.height != self.size.rows() * 4
            || !width.is_multiple_of(height)
            || self
                .tiles
                .columns
                .windows(2)
                .any(|pair| pair[1] - pair[0] != width)
            || self
                .tiles
                .rows
                .windows(2)
                .any(|pair| pair[1] - pair[0] != height)
        {
            return Err(Error::Value("camera tile size"));
        }
        let mut format = self.format();
        format.width = 4 * width;
        format.height = 4 * height;
        Ok(format)
    }
}

impl fmt::Debug for Camera<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Camera")
            .field("grid", &self.frame.tiles.grid())
            .field("tile_format", &self.format)
            .finish_non_exhaustive()
    }
}
