//! Intra macroblocks, with count prediction at 4x4 block boundaries.

use core::ops::{BitOr, Shl};
use media_picture::Frame;

use super::EncodeError;
use super::output::Output;
use super::prediction::{Modes, Place};
use super::residual::TooLarge;
use super::transform::{Levels, Steps};
use crate::decoder::macroblock::{PLACES, mean};
use crate::decoder::transform::Scales;

/// The nonzero counts of the blocks along one edge, four of luma
/// and two each of blue and red. At a frame boundary there is no count.
pub(super) type Edge = [Option<u8>; 8];

/// Neighbors of the next 4x4 block. Each coded count replaces the one
/// on its left and the one above for the following blocks.
#[derive(Clone, Copy)]
pub(super) struct Counts {
    pub(super) left: Edge,
    pub(super) above: Edge,
}

/// The quantizer at the start of a slice, and the smallest AC level kept.
#[derive(Clone, Copy)]
pub(super) struct Quality {
    pub(super) qp: u8,
    pub(super) minimum: i32,
}

impl Counts {
    fn near(&self, x: usize, y: usize) -> u8 {
        mean([self.left[y], self.above[x]])
    }

    fn block(
        &mut self,
        out: &mut Output,
        x: usize,
        y: usize,
        levels: &[i32],
        coded: bool,
    ) -> Result<(), TooLarge> {
        let count = if coded {
            out.residual(levels, self.near(x, y))?
        } else {
            0
        };
        self.left[y] = Some(count);
        self.above[x] = Some(count);
        Ok(())
    }

    /// The DC count of a luma macroblock uses the neighbors of
    /// its upper left AC block and does not replace them (9.2.1).
    fn write(&mut self, out: &mut Output, levels: &Levels, pattern: u8) -> Result<(), TooLarge> {
        out.residual(&levels.luma_dc, self.near(0, 0))?;
        for (i, (x, y)) in PLACES.into_iter().enumerate() {
            let coded = pattern & 1_u8.shl(i / 4) != 0;
            self.block(out, x, y, &levels.luma[4 * y + x][1..], coded)?;
        }
        if pattern >= 16 {
            for dc in &levels.color_dc {
                out.residual(dc, 0)?;
            }
        }
        for (plane, blocks) in levels.color.iter().enumerate() {
            let start = 4 + plane * 2;
            for (i, block) in blocks.iter().enumerate() {
                self.block(
                    out,
                    start + i % 2,
                    start + i / 2,
                    &block[1..],
                    pattern >= 32,
                )?;
            }
        }
        Ok(())
    }
}

impl Levels {
    /// Intra16x16 stores either all four groups of luma AC coefficients
    /// or none. Color can be absent, DC only, or both DC and AC.
    fn pattern(&self) -> u8 {
        let luma = if self.luma.iter().flatten().any(|&q| q != 0) {
            15_u8
        } else {
            0
        };
        let color = if self.color.iter().flatten().flatten().any(|&q| q != 0) {
            32
        } else if self.color_dc.iter().flatten().any(|&q| q != 0) {
            16
        } else {
            0
        };
        luma.bitor(color)
    }
}

impl Output {
    /// Table 7-11 folds luma mode and coded block pattern into `mb_type`.
    fn intra(&mut self, modes: &Modes, pattern: u8, qp: u8, prior: u8) {
        let color = u32::from(pattern / 16);
        let luma = u32::from(!pattern.is_multiple_of(16));
        self.ue(1 + u32::from(modes.luma) + 4 * color + 12 * luma);
        self.ue(modes.color.into());
        // The shortest change of QP, wrapping at the ends of the range.
        self.se((i32::from(qp) - i32::from(prior) + 26).rem_euclid(52) - 26);
    }
}

/// What is shared by the macroblocks of a picture.
pub(super) struct Slice<'a> {
    pub(super) frame: &'a mut Frame<u8>,
    pub(super) out: &'a mut Output,
    pub(super) scales: &'a Scales,
    pub(super) quality: Quality,

    /// Previous quantizer in decoding order, initially `SliceQPY`.
    pub(super) prior: u8,
}

impl Slice<'_> {
    /// Try the requested scale first. A macroblock may take no more
    /// than 3200 bits and a level prefix may have at most 15 zeros.
    pub(super) fn encode(
        &mut self,
        input: &Frame<u8>,
        place: Place,
        near: &mut Counts,
    ) -> Result<(), EncodeError> {
        // Even before retrying, fewer than 400 coefficients, each with at
        // most 28 level bits and 11 run bits, and fewer than 32 block headers.
        self.out.reserve(4096)?;
        let samples = place.samples(input);
        let modes = samples.intra(place, self.frame);
        let differences = samples.differences(place, self.frame);
        let mark = self.out.mark();
        let mut qp = self.quality.qp;
        loop {
            let steps = Steps::new(self.scales, qp);
            let levels = differences.levels(steps, self.quality.minimum);
            let pattern = levels.pattern();
            self.out.intra(&modes, pattern, qp, self.prior);
            let mut counts = *near;
            if counts.write(self.out, &levels, pattern).is_ok()
                && self.out.mark().bits - mark.bits <= 3200
            {
                levels.reconstruct(self.frame, place, steps);
                self.prior = qp;
                *near = counts;
                return Ok(());
            }
            if qp == 51 {
                return Err(EncodeError::Level);
            }
            self.out.rewind(mark);
            qp = (qp + 3).min(51);
        }
    }
}
