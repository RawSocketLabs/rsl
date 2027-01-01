//! Intra and predicted macroblocks, with count prediction at 4x4 block boundaries.

use core::ops::{BitOr, Shl};
use media_picture::Frame;

use super::EncodeError;
use super::motion::{Prediction, Reference};
use super::output::Output;
use super::prediction::Place;
use super::residual::TooLarge;
use super::transform::{Levels, Steps};
use crate::decoder::macroblock::{INTER_PATTERNS, PLACES, mean};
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
        if let Some(dc) = &levels.luma_dc {
            out.residual(dc, self.near(0, 0))?;
        }
        let first = usize::from(levels.luma_dc.is_some());
        for (i, (x, y)) in PLACES.into_iter().enumerate() {
            let coded = pattern & 1_u8.shl(i / 4) != 0;
            self.block(out, x, y, &levels.luma[4 * y + x][first..], coded)?;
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
    /// or none. An inter macroblock signals each 8x8 group separately.
    /// Color can be absent, DC only, or both DC and AC.
    fn pattern(&self) -> u8 {
        let mut luma = 0_u8;
        for (i, (x, y)) in PLACES.into_iter().enumerate() {
            if self.luma[4 * y + x].iter().any(|&q| q != 0) {
                if self.luma_dc.is_some() {
                    luma = 15;
                    break;
                }
                luma = luma.bitor(1_u8.shl(i / 4));
            }
        }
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
    /// Tables 7-11 and 7-13. Intra16x16 carries the pattern in its
    /// type. `P_L0_16x16` sends it after the motion vector difference.
    fn header(&mut self, prediction: &Prediction, is_p: bool, pattern: u8) {
        match prediction {
            Prediction::Intra(modes) => {
                let color = u32::from(pattern / 16);
                let luma = u32::from(!pattern.is_multiple_of(16));
                self.ue(5 * u32::from(is_p) + 1 + u32::from(modes.luma) + 4 * color + 12 * luma);
                self.ue(modes.color.into());
            }
            Prediction::Inter { delta, .. } => {
                self.ue(0);
                self.se(delta.x.into());
                self.se(delta.y.into());
                let code = INTER_PATTERNS
                    .iter()
                    .position(|&p| p == pattern)
                    .expect("a pattern for 4:2:0");
                self.ue(u32::try_from(code).expect("48 patterns"));
            }
        }
    }
}

/// What is shared by the macroblocks of a picture.
pub(super) struct Slice<'a> {
    pub(super) frame: &'a mut Frame<u8>,
    pub(super) out: &'a mut Output,
    pub(super) scales: &'a Scales,
    pub(super) quality: Quality,

    /// Available only for P slices.
    pub(super) reference: Option<Reference<'a>>,

    /// Macroblocks omitted since the last coded one.
    pub(super) skipped: u32,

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
        let intra = samples.intra(place, self.frame);
        // On the last whole-picture attempt, code the sixteen block
        // means together. For example, a checkerboard predicted from
        // solid black would repeat the same DC level sixteen times.
        let prediction = match &mut self.reference {
            Some(reference) if self.quality.minimum < Quality::LAST => {
                reference.choose(&samples, place, self.frame, intra, self.quality.qp)
            }
            _ => Prediction::Intra(intra),
        };
        let is_intra = matches!(prediction, Prediction::Intra(_));
        let differences = samples.differences(place, self.frame);
        let mark = self.out.mark();
        let mut quality = self.quality;
        loop {
            let qp = quality.qp;
            let steps = Steps::new(self.scales, qp);
            let levels = differences.levels(steps, quality.minimum, is_intra);
            let pattern = levels.pattern();
            if pattern == 0 && matches!(prediction, Prediction::Inter { can_skip: true, .. }) {
                self.skipped += 1;
                *near = Counts {
                    left: [Some(0); 8],
                    above: [Some(0); 8],
                };
                return Ok(());
            }
            if self.reference.is_some() {
                self.out.ue(self.skipped);
            }
            let start = self.out.mark().bits;
            self.out
                .header(&prediction, self.reference.is_some(), pattern);
            let changed = is_intra || pattern != 0;
            if changed {
                // The shortest change of QP, wrapping at the ends of the range.
                self.out
                    .se((i32::from(qp) - i32::from(self.prior) + 26).rem_euclid(52) - 26);
            }
            let mut counts = *near;
            if counts.write(self.out, &levels, pattern).is_ok()
                && self.out.mark().bits - start <= 3200
                && levels.reconstruct(self.frame, place, steps).is_some()
            {
                if changed {
                    self.prior = qp;
                }
                self.skipped = 0;
                *near = counts;
                return Ok(());
            }
            self.out.rewind(mark);
            quality.coarsen(3)?;
        }
    }
}
