//! Tile positions and lengths (sections 6.2.13, 6.4 and 7.4.1).

use core::iter::FusedIterator;
use core::ops::Range;

use crate::bits::Bits;
use crate::{Error, Image};

/// The tiles of a frame, in raster order. Use a clone to iterate again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tiles<'a> {
    /// The number of tile columns and rows.
    grid: (u16, u16),

    /// Width and height of the frame in units of 8 luma samples, rounded up.
    blocks: (u32, u32),

    /// The next tile, counting across first.
    next: u16,

    /// Tile sizes and coded data still to come.
    bytes: &'a [u8],
}

/// A tile, including the coded bytes of a tile with no superblocks.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tile<'a> {
    /// Vertical range in rows of 8 luma samples, rounded up at the edge.
    pub rows: Range<u32>,

    /// Horizontal range in columns of 8 luma samples.
    pub columns: Range<u32>,

    /// Entropy-coded bytes, including padding and excluding the length.
    pub data: &'a [u8],
}

impl<'a> Tiles<'a> {
    /// Reads the end of the uncompressed header and separates out the compressed header.
    pub(crate) fn read(mut bits: Bits<'a>, image: Image) -> Result<(&'a [u8], Self), Error> {
        let format = image.format;
        let blocks = (format.width.div_ceil(8), format.height.div_ceil(8));
        let across = blocks.0.div_ceil(8);
        let mut columns = 1;
        while 64 * u32::from(columns) < across {
            columns *= 2;
        }
        while 8 * u32::from(columns) <= across && bits.flag()? {
            columns *= 2;
            if columns > 64 {
                return Err(Error::Value("tile_cols_log2"));
            }
        }
        let rows = if !bits.flag()? {
            1
        } else if bits.flag()? {
            4
        } else {
            2
        };
        let size = bits.short()? as usize;
        if size == 0 {
            return Err(Error::Value("header_size_in_bytes"));
        }
        let (header, bytes) = bits.aligned()?.split_at_checked(size).ok_or(Error::Short)?;
        let tiles = Self {
            grid: (columns, rows),
            blocks,
            next: 0,
            bytes,
        };

        // Validate every length before the caller sees the header or any reference slots change.
        let mut check = tiles.clone();
        while check.len() > 0 {
            check.take_data()?;
        }
        Ok((header, tiles))
    }

    /// Number of tile columns and rows in the whole frame.
    #[must_use]
    pub const fn dimensions(&self) -> (u16, u16) {
        self.grid
    }

    fn take_data(&mut self) -> Result<&'a [u8], Error> {
        let (data, rest) = if self.len() == 1 {
            (self.bytes, &[][..])
        } else {
            let (&length, bytes) = self.bytes.split_first_chunk().ok_or(Error::Short)?;
            let length = usize::try_from(u32::from_be_bytes(length)).map_err(|_| Error::Short)?;
            if length == 0 {
                return Err(Error::Value("tile_size"));
            }
            bytes.split_at_checked(length).ok_or(Error::Short)?
        };
        if data.is_empty() {
            return Err(Error::Short);
        }
        self.bytes = rest;
        self.next += 1;
        Ok(data)
    }
}

impl<'a> Iterator for Tiles<'a> {
    type Item = Tile<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let (across, down) = self.grid;
        if self.next == across * down {
            return None;
        }
        let column = self.next % across;
        let row = self.next / across;
        let data = self.take_data().expect("validated tile sizes");
        Some(Tile {
            rows: part(row, down, self.blocks.1),
            columns: part(column, across, self.blocks.0),
            data,
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let count = usize::from(self.grid.0 * self.grid.1 - self.next);
        (count, Some(count))
    }
}

impl ExactSizeIterator for Tiles<'_> {}
impl FusedIterator for Tiles<'_> {}

/// Split whole superblocks, then clip the last one to the size in blocks of 8 samples.
fn part(index: u16, count: u16, blocks: u32) -> Range<u32> {
    let offset = |n: u16| ((u32::from(n) * blocks.div_ceil(8) / u32::from(count)) * 8).min(blocks);
    offset(index)..offset(index + 1)
}
