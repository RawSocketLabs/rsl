//! Which samples around a transform are there already (`BlockDecoded`).

use core::ops::{BitOrAssign, Range, Shl, Shr};

/// The most units of 4 samples along a superblock.
const MOST_SIDE: usize = 32;

/// Which parts of a superblock and of what is around it are known in a plane.
#[derive(Clone, Copy, Debug)]
pub(super) struct Known {
    /// For each row of units of 4x4 samples a bit for each of them. The first row is the one above the superblock, and the
    /// lowest bit the unit to the left of it.
    rows: [u64; MOST_SIDE + 2],
}

impl Known {
    /// Nothing at all.
    pub(super) const fn new() -> Self {
        Self {
            rows: [0; MOST_SIDE + 2],
        }
    }

    /// What is known before anything of a superblock is, which has these units across and down. `across` and `down` are
    /// how many there are up to the end of the tile. If the superblock is at the start of the tile, the units before it count as
    /// known here as well.
    pub(super) fn start(&mut self, (width, height): (u32, u32), across: u32, down: u32) {
        // One unit further than the superblock goes, unless the tile ends there.
        self.rows = [0; MOST_SIDE + 2];
        self.rows[0] = bits(0..across.min(width + 1) + 1);
        for row in self.rows.iter_mut().skip(1).take(down.min(height) as usize) {
            *row = 1;
        }
    }

    /// Notes that a rectangle is known.
    pub(super) fn add(&mut self, rows: Range<u32>, columns: Range<u32>) {
        let columns = bits(columns.start + 1..columns.end + 1);
        for row in rows {
            // What is beyond the superblock is never asked for.
            if let Some(row) = self.rows.get_mut(row as usize + 1) {
                row.bitor_assign(columns);
            }
        }
    }

    /// Whether the unit above and to the right of a rectangle is known.
    pub(super) fn has_above_right(&self, row: u32, end: u32) -> bool {
        self.has(row, end + 1)
    }

    /// Whether the unit below and to the left of a rectangle is known.
    pub(super) fn has_below_left(&self, end: u32, column: u32) -> bool {
        self.has(end + 1, column)
    }

    /// Whether a unit is known, if both numbers count from the ones before the superblock.
    fn has(&self, row: u32, column: u32) -> bool {
        self.rows
            .get(row as usize)
            .is_some_and(|row| row.shr(column) % 2 == 1)
    }
}

/// These bits are 1.
fn bits(range: Range<u32>) -> u64 {
    1_u64.shl(range.end) - 1_u64.shl(range.start)
}
