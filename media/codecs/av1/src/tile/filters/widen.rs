//! Makes a picture wider that was coded with fewer columns than it is shown with (section 7.16).

use core::ops::{BitAnd, Shl, Shr};

use media_picture::Frame as Canvas;

use crate::Frame;
use crate::tile::Pixel;
use crate::tile::block::Blocks;
use crate::tile::size::halvings;
use crate::tile::tables::UPSCALE;

/// By how many bits positions are finer than samples.
const POSITION: u32 = 14;

/// Makes the rows of a plane wider.
pub(super) struct Widener {
    /// Largest sample in the stream, which can use fewer bits than the storage type.
    most: i32,

    /// How far the new samples are from each other between the old ones, in parts of 2^14.
    step: i32,

    /// Where the first one is.
    start: i32,

    /// How many old samples there are. Those up to the end of the last block count, too.
    coded: usize,

    /// How many new samples there are.
    width: usize,

    /// How many rows there are.
    height: usize,

    /// Width and height of a coded 64x64 square on this plane after upscaling.
    square: (usize, usize),
}

impl Widener {
    pub(super) fn new(frame: &Frame, plane: usize) -> Self {
        let (x, y) = halvings(frame.sequence.layout, plane);
        let half = |size: u32, halving: u8| size.div_ceil(1_u32.shl(halving));
        let old = half(frame.size.coded_width, x).cast_signed();
        let new = half(frame.size.width, x).cast_signed();
        let step = (old.shl(POSITION) + new / 2) / new;
        let error = new * step - old.shl(POSITION);
        // Half of the difference to the first sample, and to the middle of the 64 filters.
        let start = (-(new - old).shl(POSITION - 1) + new / 2) / new + 128 - error / 2;
        let start = start.bitand(1_i32.shl(POSITION) - 1) - 1_i32.shl(POSITION);
        Self {
            most: 1_i32.shl(frame.sequence.bits) - 1,
            step,
            start,
            coded: (4 * frame.size.columns() as usize).shr(x),
            width: new.unsigned_abs() as usize,
            height: half(frame.size.height, y) as usize,
            square: (
                (8 * usize::from(frame.size.superres_denominator)).shr(x),
                64_usize.shr(y),
            ),
        }
    }

    /// Widens a plane in place, keeping only one row of the coded picture.
    pub(super) fn widen<S: Pixel>(
        &self,
        picture: &mut Canvas<S>,
        plane: usize,
        scratch: &mut [S],
        gaps: Option<&Blocks>,
    ) {
        let from = &mut scratch[..self.coded];
        let mut samples = picture.stored_mut(plane);
        for (y, row) in samples.rows_mut().take(self.height).enumerate() {
            from.copy_from_slice(&row[..self.coded]);
            self.widen_row(from, row);

            // The eight taps reach into the neighboring tile. None of its detail belongs in a lost square.
            if let Some(blocks) = gaps {
                let (width, height) = self.square;
                for (x, square) in row[..self.width].chunks_mut(width).enumerate() {
                    if blocks.lost(y / height, x) {
                        square.fill(S::of((self.most + 1) / 2));
                    }
                }
            }
        }
    }

    /// Fills a wider row.
    pub(super) fn widen_row<S: Pixel>(&self, from: &[S], to: &mut [S]) {
        let from = &from[..self.coded];
        let mut position = self.start;
        for to in &mut to[..self.width] {
            let first = position.shr(POSITION) - 3;
            let filter = &UPSCALE[position.shr(8_u32).bitand(63).unsigned_abs() as usize];
            let sum: i32 = (first..)
                .zip(filter)
                .map(|(at, &weight)| {
                    let index = (at.max(0).unsigned_abs() as usize).min(self.coded - 1);
                    from[index].value() * i32::from(weight)
                })
                .sum();
            *to = S::of((sum + 64).shr(7_u32).clamp(0, self.most));
            position += self.step;
        }
    }
}
