//! The tiles of a camera view (sections 5.12 and 6.11).

use core::iter::FusedIterator;

use crate::Error;

/// A list of tiles from externally supplied anchor pictures. The list borrows all coded data.
/// Iterate in output order, left to right and then top to bottom. The output can be sparse.
/// Only destinations named by the entries are written.
///
/// ```
/// use media_av1::TileList;
///
/// // A 2 by 1 output, with only the left tile present.
/// let mut list = TileList::new(&[1, 0, 0, 0, 3, 1, 2, 0, 0, 0x80])?;
/// assert_eq!(list.dimensions(), (2, 1));
/// let entry = list.next().unwrap();
/// assert_eq!((entry.anchor, entry.row, entry.column), (3, 1, 2));
/// assert_eq!(entry.destination, (0, 0));
/// # Ok::<(), media_av1::Error>(())
/// ```
#[derive(Clone, Debug)]
pub struct TileList<'a> {
    /// Width in tiles, including empty cells.
    columns: u16,

    /// Height in tiles, including empty cells.
    rows: u16,

    /// The number actually present.
    count: u16,

    /// The next destination in raster order.
    index: u16,

    /// The validated entries still to come.
    bytes: &'a [u8],
}

/// One independently coded tile. Several entries may use the same source coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TileEntry<'a> {
    /// Index of the picture for prediction (`anchor_frame_idx`), from 0 to 127.
    pub anchor: u8,

    /// Row of the tile in the camera frame (`anchor_tile_row`).
    pub row: u8,

    /// Column in that frame (`anchor_tile_col`).
    pub column: u8,

    /// Column and row in the output grid, starting at (0, 0).
    pub destination: (u16, u16),

    /// Coded samples of this tile (`coded_tile_data`).
    pub data: &'a [u8],
}

impl<'a> TileList<'a> {
    /// Reads the body of a [`Kind::TileList`](crate::Kind::TileList) unit. Checks the entire list
    /// before exposing any entries, without allocating storage for them.
    ///
    /// # Errors
    ///
    /// If a length, count, anchor index or coordinate exceeds its limit or bytes are missing or
    /// left over. A camera can have fewer than 64 rows or columns and further restrict the coordinates.
    pub fn new(body: &'a [u8]) -> Result<Self, Error> {
        let (&[width, height, high, low], bytes) = body.split_first_chunk().ok_or(Error::Short)?;
        let columns = u16::from(width) + 1;
        let rows = u16::from(height) + 1;
        let last_index = u16::from_be_bytes([high, low]);
        if last_index >= 512 || u32::from(last_index) >= u32::from(columns) * u32::from(rows) {
            return Err(Error::Value("tile_count_minus_1"));
        }
        let list = Self {
            columns,
            rows,
            count: last_index + 1,
            index: 0,
            bytes,
        };
        let mut check = list.clone();
        while check.index < check.count {
            check.read()?;
        }
        if !check.bytes.is_empty() {
            return Err(Error::Extra);
        }
        Ok(list)
    }

    /// Width and height of the output in tiles. Each can be 1 to 256.
    #[must_use]
    pub const fn dimensions(&self) -> (u16, u16) {
        (self.columns, self.rows)
    }

    fn read(&mut self) -> Result<TileEntry<'a>, Error> {
        let (&[anchor, row, column, high, low], bytes) =
            self.bytes.split_first_chunk().ok_or(Error::Short)?;
        if anchor >= 128 {
            return Err(Error::Value("anchor_frame_idx"));
        }
        // No camera can have more than MAX_TILE_ROWS by MAX_TILE_COLS (sections 6.8.14 and 6.11.2).
        if row >= 64 || column >= 64 {
            return Err(Error::Value("anchor tile coordinates"));
        }
        let size = usize::from(u16::from_be_bytes([high, low])) + 1;
        let (data, after) = bytes.split_at_checked(size).ok_or(Error::Short)?;
        self.bytes = after;
        let index = self.index;
        self.index += 1;
        Ok(TileEntry {
            anchor,
            row,
            column,
            destination: (index % self.columns, index / self.columns),
            data,
        })
    }
}

impl<'a> Iterator for TileList<'a> {
    type Item = TileEntry<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        (self.index < self.count).then(|| self.read().expect("validated tile list"))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = usize::from(self.count - self.index);
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for TileList<'_> {}
impl FusedIterator for TileList<'_> {}
