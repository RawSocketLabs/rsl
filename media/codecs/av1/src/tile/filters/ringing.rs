//! Reduces ringing around the edges of what a picture shows (section 7.15).
//!
//! Each block of 8x8 samples is smoothed along its direction, and less so next to that. All of it works on the picture as it
//! was before this filter. So the rows that are still needed are copied, and the picture itself is changed.

use alloc::vec::Vec;
use core::array;
use core::ops::{Shl, Shr};

use media_picture::Frame as Canvas;

use crate::frame::{Cdef, Strength};
use crate::tile::block::Blocks;
use crate::tile::size::halvings;
use crate::tile::{Pixel, buffer};
use crate::{Error, Frame};

/// How far from a sample others are looked at.
const REACH: usize = 2;

/// Stands for samples outside of the picture.
const OUTSIDE: i16 = -1;

/// Where the two samples along each direction are, in rows and columns (`Cdef_Directions`). Those on the other side are
/// opposite to them.
const PLACES: [[(isize, isize); 2]; 8] = [
    [(-1, 1), (-2, 2)],
    [(0, 1), (-1, 2)],
    [(0, 1), (0, 2)],
    [(0, 1), (1, 2)],
    [(1, 1), (2, 2)],
    [(1, 0), (2, 1)],
    [(1, 0), (2, 0)],
    [(1, 0), (2, -1)],
];

/// The directions in a color plane that is only half as wide, but as high as brightness (`Cdef_Uv_Dir`).
const NARROW: [u8; 8] = [7, 0, 2, 4, 5, 6, 6, 6];

/// The sum over some samples is divided by how many they are. This is what to multiply with instead for 1 to 8 of them, so
/// that all of it is 840 times too large (`Div_Table`).
const SHARES: [i32; 9] = [0, 840, 420, 280, 210, 168, 140, 120, 105];

/// Reduces the ringing in a frame.
pub(super) struct Cleaner<'a> {
    /// Sample depth and layout.
    frame: &'a Frame,

    /// Damping and strengths signaled in the header.
    settings: &'a Cdef,

    /// Identifies skipped areas.
    blocks: &'a Blocks,

    /// The number of the strengths for each square of 64x64 samples.
    chosen: &'a [Option<u8>],
}

/// Some rows of a plane as they were before.
#[derive(Debug)]
pub(super) struct Rows {
    /// They have [`REACH`] more rows above and below, and more columns on both sides.
    samples: Vec<i16>,

    /// How far a sample is from the one below it.
    stride: usize,

    /// How many samples each row of the plane has.
    width: usize,

    /// How many rows are changed at once.
    height: usize,
}

/// How a block of a plane is changed.
struct Change {
    /// How strong the filter is along the direction and next to it, for this depth of samples.
    strengths: [i16; 2],

    /// By how many bits a difference is shifted for each, before it reduces its own effect.
    shifts: [u32; 2],

    /// How much the nearer and the farther samples along the direction count, in parts of 16.
    weights: [i16; 2],

    /// Index in [`PLACES`], starting at the upward diagonal, with 2 horizontal and 6 vertical.
    direction: usize,
}

/// Where another sample is, and how it counts.
struct Tap {
    /// Offset in samples in the buffered rows.
    offset: isize,

    /// Maximum difference in units of this plane's samples.
    strength: i16,

    /// Right shift of the absolute difference for damping.
    shift: u32,

    /// Contribution in sixteenths of the constrained difference.
    weight: i16,
}

impl<'a> Cleaner<'a> {
    pub(super) const fn new(
        frame: &'a Frame,
        settings: &'a Cdef,
        blocks: &'a Blocks,
        chosen: &'a [Option<u8>],
    ) -> Self {
        Self {
            frame,
            settings,
            blocks,
            chosen,
        }
    }

    /// Filters all blocks.
    pub(super) fn clean<S: Pixel>(&self, picture: &mut Canvas<S>, before: &mut [Rows]) {
        let layout = self.frame.sequence.layout;
        let rows = self.blocks.rows;
        let end = |plane| {
            let rows = rows as usize * 4;
            rows.shr(halvings(layout, plane).1)
        };
        for (plane, rows) in before.iter_mut().enumerate() {
            let samples = picture.stored(plane);
            let stride = samples.stride();
            rows.load(&samples.samples()[..end(plane) * stride], stride, REACH, 0);
        }
        for row in (0..rows).step_by(2) {
            self.clean_row(picture, before, row);
            for (plane, before) in before.iter_mut().enumerate() {
                let samples = picture.stored(plane);
                let next = (row as usize / 2 + 1) * before.height + REACH;
                let stride = samples.stride();
                before.advance(&samples.samples()[..end(plane) * stride], stride, next);
            }
        }
    }

    /// Filters the blocks of 8x8 samples that start in a row, which is in units of 4 samples.
    fn clean_row<S: Pixel>(&self, picture: &mut Canvas<S>, before: &[Rows], row: u32) {
        let sequence = &self.frame.sequence;
        let squares = self.blocks.columns.div_ceil(16);
        for column in (0..self.blocks.columns).step_by(2) {
            let square = row / 16 * squares + column / 16;
            let Some(chosen) = self.chosen[square as usize].map(usize::from) else {
                continue;
            };
            let is_empty = [(0, 0), (0, 1), (1, 0), (1, 1)]
                .iter()
                .all(|(y, x)| self.blocks.get(row + y, column + x).is_empty);
            if is_empty {
                continue;
            }
            let (direction, contrast) = before[0].direction(4 * column as usize, sequence.bits);
            for (plane, before) in before.iter().enumerate() {
                let (x, y) = halvings(sequence.layout, plane);
                let strengths = if plane == 0 {
                    &self.settings.luma
                } else {
                    &self.settings.chroma
                };
                let strength = strengths[chosen];
                let direction = if (x, y) == (1, 0) {
                    usize::from(NARROW[direction])
                } else {
                    direction
                };
                let damping = self.settings.damping - u8::from(plane > 0);
                let contrast = (plane == 0).then_some(contrast);
                let change = Change::new(strength, contrast, direction, damping, sequence.bits);
                if change.strengths == [0, 0] {
                    continue;
                }
                let mut samples = picture.stored_mut(plane);
                let place = (row as usize * 4).shr(y);
                let rows = samples.rows_mut().skip(place).take(before.height);
                let start = (column as usize * 4).shr(x);
                if x == 1 {
                    before.change::<_, 4>(rows, start, &change);
                } else {
                    before.change::<_, 8>(rows, start, &change);
                }
            }
        }
    }
}

impl Rows {
    /// Room for a row of blocks and their neighbors, including the borders outside the frame.
    pub(super) fn new(frame: &Frame, plane: usize, left: &mut u64) -> Result<Self, Error> {
        let (x, y) = halvings(frame.sequence.layout, plane);
        let width = (4 * frame.size.columns() as usize).shr(x);
        let height = 8_usize.shr(y);
        let own = width + 2 * REACH;
        Ok(Self {
            samples: buffer(own * (height + 2 * REACH), OUTSIDE, left)?,
            stride: own,
            width,
            height,
        })
    }

    /// Goes on to the next blocks, for which `next` is the first row of the plane that is not here yet.
    fn advance<S: Pixel>(&mut self, samples: &[S], stride: usize, next: usize) {
        self.samples.copy_within(self.height * self.stride.., 0);
        self.load(samples, stride, 2 * REACH, next);
    }

    /// Copies rows of the plane from `next` on, and puts them from `first` on.
    fn load<S: Pixel>(&mut self, samples: &[S], stride: usize, first: usize, next: usize) {
        let mut rows = samples.chunks_exact(stride).skip(next);
        for own in self.samples.chunks_exact_mut(self.stride).skip(first) {
            let own = &mut own[REACH..][..self.width];
            if let Some(row) = rows.next() {
                for (own, &sample) in own.iter_mut().zip(row) {
                    let sample: u16 = sample.into();
                    *own = sample.cast_signed();
                }
            } else {
                own.fill(OUTSIDE);
            }
        }
    }

    /// Finds the direction of a block of brightness that starts at a column (section 7.15.2), and how much it differs from
    /// the one that is at a right angle to it.
    fn direction(&self, column: usize, bits: u8) -> (usize, i32) {
        // The sums along the lines of each direction, of which there are up to 15.
        let mut lines = [[0_i32; 15]; 8];
        let rows = self.samples.chunks_exact(self.stride).skip(REACH);
        for (y, row) in rows.take(8).enumerate() {
            for (x, sample) in row[REACH + column..][..8].iter().enumerate() {
                let sample = i32::from(sample.shr(bits - 8)) - 128;
                let places = [
                    y + x,
                    y + x / 2,
                    y,
                    3 + y - x / 2,
                    7 + y - x,
                    3 - y / 2 + x,
                    x,
                    y / 2 + x,
                ];
                for (lines, place) in lines.iter_mut().zip(places) {
                    lines[place] += sample;
                }
            }
        }
        let sizes: [fn(usize) -> usize; 3] = [
            // Diagonals: 1 to 8 samples and back.
            |line| 8 - line.abs_diff(7),
            // Between them and the rows or columns: 2, 4 and 6 samples, 5 times 8, and back.
            |line| (2 * line + 2).min(8).min(22_usize.saturating_sub(2 * line)),
            |line| if line < 8 { 8 } else { 0 },
        ];
        let costs: [i32; 8] = array::from_fn(|direction| {
            let size = match direction {
                0 | 4 => sizes[0],
                2 | 6 => sizes[2],
                _ => sizes[1],
            };
            let lines = lines[direction].iter().enumerate();
            lines.map(|(at, sum)| sum * sum * SHARES[size(at)]).sum()
        });
        let mut best = 0;
        for (direction, cost) in costs.iter().enumerate() {
            if *cost > costs[best] {
                best = direction;
            }
        }
        (best, (costs[best] - costs[(best + 4) % 8]).shr(10_u32))
    }

    /// Changes a block that is `W` samples wide and starts at a column (section 7.15.3), and puts it into rows of the plane.
    fn change<'r, S: Pixel, const W: usize>(
        &self,
        rows: impl Iterator<Item = &'r mut [S]>,
        column: usize,
        change: &Change,
    ) {
        let taps = change.taps(self.stride);
        for (row, out) in (REACH..).zip(rows) {
            let at = row * self.stride + REACH + column;
            let line: [i16; W] = array::from_fn(|x| self.samples[at + x]);
            let (mut least, mut most) = (line, line);
            let mut sums = [0_i16; W];
            for tap in &taps {
                let others = &self.samples[at.wrapping_add_signed(tap.offset)..][..W];
                for x in 0..W {
                    let other = if others[x] == OUTSIDE {
                        line[x]
                    } else {
                        others[x]
                    };
                    least[x] = least[x].min(other);
                    most[x] = most[x].max(other);
                    let difference = other - line[x];
                    let size = difference.abs();
                    let effect = size.min((tap.strength - size.shr(tap.shift)).max(0));
                    sums[x] += tap.weight * if difference < 0 { -effect } else { effect };
                }
            }
            for (x, out) in out[column..][..W].iter_mut().enumerate() {
                let sum = sums[x] + 8 - i16::from(sums[x] < 0);
                let sample = (line[x] + sum.shr(4_u32)).clamp(least[x], most[x]);
                *out = S::of(sample.into());
            }
        }
    }
}

impl Change {
    /// `contrast` is how clear the direction of a block of brightness is.
    fn new(
        strength: Strength,
        contrast: Option<i32>,
        direction: usize,
        damping: u8,
        bits: u8,
    ) -> Self {
        let depth = bits - 8;
        let full = i32::from(strength.primary).shl(depth);
        let primary = match contrast {
            None => full,
            Some(0) => 0,
            Some(contrast) => {
                let clear = contrast.shr(6_u32).checked_ilog2().unwrap_or(0).min(12);
                (full * (4 + clear.cast_signed()) + 8).shr(4_u32)
            }
        };
        let secondary = i32::from(strength.secondary).shl(depth);
        let damping = u32::from(damping + depth);
        let shift = |strength: i32| damping.saturating_sub(strength.checked_ilog2().unwrap_or(0));
        let is_odd = primary.shr(depth) % 2 == 1;
        Self {
            strengths: [primary, secondary]
                .map(|strength| i16::try_from(strength).expect("at most 15 times 16")),
            shifts: [shift(primary), shift(secondary)],
            weights: if is_odd { [3, 3] } else { [4, 2] },
            direction: if full == 0 { 0 } else { direction },
        }
    }

    /// The 12 samples that a sample is compared with, where `stride` is how far it is from the one below it.
    fn taps(&self, stride: usize) -> [Tap; 12] {
        // Along the direction, and at 45 degrees to both sides of it.
        let kinds = [(0, 0), (1, 2), (1, 6)];
        array::from_fn(|number| {
            let (kind, turn) = kinds[number / 4];
            let (farther, is_opposite) = (number / 2 % 2, number % 2 == 1);
            let (down, across) = PLACES[(self.direction + turn) % 8][farther];
            let offset = down * stride.cast_signed() + across;
            Tap {
                offset: if is_opposite { -offset } else { offset },
                strength: self.strengths[kind],
                shift: self.shifts[kind],
                weight: if kind == 0 {
                    self.weights[farther]
                } else {
                    [2, 1][farther]
                },
            }
        })
    }
}
